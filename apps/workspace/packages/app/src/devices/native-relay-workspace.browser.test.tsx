import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ExperimentDefinition } from "@getpaseo/protocol/experiment";
import { afterEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { I18nextProvider } from "react-i18next";
import { i18n } from "@/i18n/i18next";
import { NativeRelayWorkspace } from "./native-relay-workspace";
import type { RelayLink, RelayOperations } from "./native-relay-link-contract";

afterEach(cleanup);

const host = { registrationId: "device-route", serverId: "fixture-host", label: "Fixture host", enabled: true };
const workspace = { id: "selected-ws", name: "Paired fixture" };
const ts = "2026-12-29T00:00:00Z";
const definition: ExperimentDefinition = {
  id: "measured-exp", title: "Measured result", objective: "Count committed bytes", hypothesis: "",
  workspaceId: workspace.id, ownerId: "fixture-editor", baselineCommit: "fixture", topology: "local",
  targetHostId: host.serverId, allowedPaths: ["README.md"], allowedCommands: ["pilsner:source-bytes"],
  providerAllowlist: [], createdAt: ts, updatedAt: ts,
  budget: { wallClockSeconds: 10, computeSeconds: 10, providerBudgetCents: 0, maxAttempts: 1, maxArtifactBytes: 4096 },
  evaluator: { command: "pilsner:source-bytes", metricName: "bytes", direction: "lowerIsBetter", version: "v1", protectedPaths: [] },
};
const idle = { ...definition, id: "idle-exp", title: "Unmeasured result" };
type Request = ({ op: "research" } & RelayOperations["research"]["input"])
  | ({ op: "swarm" } & RelayOperations["swarm"]["input"]);

function setup({ runId: initialRun = "measured-run", wrongReceipt = false, decisionFailure }: {
  runId?: string;
  wrongReceipt?: boolean;
  decisionFailure?: "hostError" | "uncertain";
} = {}) {
  let authorized = false;
  let decided = false;
  let changed = false;
  let delayList: Promise<void> | undefined;
  let release!: () => void;
  const result = (type: string, payload: object) => ({ ok: true, result: { type, payload } });
  const link = vi.fn(async (input: Request | { op: "workspaces"; registrationId: string }) => {
    expect(input.registrationId).toBe(host.registrationId);
    if (input.op === "workspaces") {
      return { ok: true, result: { workspaces: [workspace], nextCursor: null } };
    }
    if (!authorized) return { ok: false, error: "invalid" };
    const request = input.request;
    const requestId = request.requestId;
    if (request.type === "workspace.swarm.list.request") {
      await delayList;
      return result("workspace.swarm.list.response", { requestId, workspaceId: workspace.id,
        swarms: [{ id: "swarm-1", workspaceId: workspace.id, title: "Saved workflow", ownerId: "local-owner",
          nodes: [], budget: { wallClockSeconds: 300, providerBudgetCents: 0, maxParallel: 1, maxChildren: 1, maxDepth: 1 },
          autoApproveThrough: 0, evaluatorRequired: false, createdAt: ts, updatedAt: ts }],
      });
    }
    if (request.type === "workspace.experiment.list.request") {
      expect(request.workspaceId).toBe(workspace.id);
      return result("workspace.experiment.list.response", {
        requestId, workspaceId: workspace.id, experiments: [definition, idle],
      });
    }
    if (request.type === "workspace.experiment.inspect.request") {
      const selected = request.experimentId === definition.id ? definition : idle;
      const runId = changed ? "replacement-run" : initialRun;
      return result("workspace.experiment.inspect.response", {
        requestId, definition: selected,
        runs: selected === idle ? [] : [{ id: runId, experimentId: selected.id, status: decided ? "kept" : "paused",
          revision: 1, baselineCommit: "fixture", spentSeconds: 1, spentCents: 0, attemptCount: 1, createdAt: ts }],
        attempts: selected === idle ? [] : [{ id: "attempt", runId, attempt: 1, status: "measured" }],
        metrics: selected === idle ? [] : [{ id: "metric", runId, attemptId: "attempt", name: "bytes",
          value: "14", direction: "lowerIsBetter", evaluatorVersion: "v1", createdAt: ts }],
        artifacts: [],
      });
    }
    if (request.type === "workspace.experiment.decision.request") {
      expect(request.runId).toBe(initialRun);
      expect(request.decision).toBe(decisionFailure ? "discard" : "keep");
      expect(request.reason).toBe("Verified the measurement");
      if (decisionFailure) return { ok: false, error: decisionFailure };
      decided = true;
      return result("workspace.experiment.decision.response", { requestId: wrongReceipt ? "old" : requestId, applied: true, decision: {
        id: "kept", runId: request.runId, decision: request.decision, reason: request.reason,
        actorId: "fixture-editor", idempotencyKey: request.idempotencyKey, createdAt: ts,
      } });
    }
    throw new Error("Review mode attempted to author or launch an experiment");
  });
  render(<NativeRelayWorkspace host={host} link={link as unknown as RelayLink} onBack={() => {}} />);
  return {
    grant: () => { authorized = true; },
    revoke: () => { authorized = false; },
    replaceRun: () => { changed = true; },
    holdSwarmList: () => { delayList = new Promise<void>(resolve => { release = resolve; }); },
    releaseSwarmList: () => release(),
    requests: () => link.mock.calls.flatMap(([input]) => input.op === "research" ? [input.request.type] : []),
  };
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const selectWorkspace = async () => fireEvent.click(await screen.findByRole("button", { name: workspace.name }));
const unavailable = "Research is unavailable on this connection. Ask the workspace owner to grant access.";

const directory = (...items: (typeof workspace)[]) =>
  ({ ok: true, result: { workspaces: items, nextCursor: null } });

function pairedDirectory(link: unknown, current = host, until = Date.now() + 15_000) {
  return <I18nextProvider i18n={i18n}>
    <NativeRelayWorkspace host={current} link={link as RelayLink} onBack={() => {}} grantCheckUntil={until} />
  </I18nextProvider>;
}

it("finds a delayed workspace grant after pairing without replaying the join", async () => {
  const link = vi.fn().mockResolvedValueOnce(directory()).mockResolvedValue(directory(workspace));
  render(pairedDirectory(link));
  await screen.findByText("Checking workspace access…");
  expect(screen.queryByText("No workspaces available.")).toBeNull();
  await screen.findByRole("button", { name: workspace.name });
  expect(link.mock.calls.map(([request]) => request.op)).toEqual(["workspaces", "workspaces"]);
});

it("settles an empty list and makes only one request on manual refresh", async () => {
  const link = vi.fn().mockResolvedValue(directory());
  render(pairedDirectory(link));
  await screen.findByText("No workspaces available.", {}, { timeout: 3500 });
  expect(link).toHaveBeenCalledTimes(3);
  link.mockResolvedValue(directory(workspace));
  await page.getByRole("button", { name: "Refresh workspaces" }).click();
  await screen.findByRole("button", { name: workspace.name });
  expect(link).toHaveBeenCalledTimes(4);
});

it("does not repeat denied reads or retry an old registration", async () => {
  const link = vi.fn().mockResolvedValueOnce({ ok: false, error: "invalid" }).mockResolvedValue(directory());
  const view = render(pairedDirectory(link));
  await screen.findByRole("alert");
  expect(link).toHaveBeenCalledOnce();
  view.rerender(pairedDirectory(link, { ...host, registrationId: "other" }, Date.now() - 1));
  await screen.findByText("No workspaces available.");
  expect(link).toHaveBeenCalledTimes(2);
});

it("cancels a pending grant check when the host changes", async () => {
  const link = vi.fn().mockResolvedValueOnce(directory()).mockResolvedValue(directory(workspace));
  const view = render(pairedDirectory(link));
  await screen.findByText("Checking workspace access…");
  view.rerender(pairedDirectory(link, { ...host, registrationId: "other", serverId: "other-server" }));
  await screen.findByRole("button", { name: workspace.name });
  await act(() => new Promise<void>(resolve => setTimeout(resolve, 450)));
  expect(link.mock.calls.map(([request]) => request.registrationId)).toEqual([host.registrationId, "other"]);
});

it("names each destination and leaves the parent sheet open when returning to workspaces", async () => {
  const onBack = vi.fn();
  const link = vi.fn(async () => ({ ok: true, result: { workspaces: [workspace], nextCursor: null } }));
  render(<I18nextProvider i18n={i18n}>
    <NativeRelayWorkspace host={host} link={link as unknown as RelayLink} onBack={onBack} />
  </I18nextProvider>);
  await selectWorkspace();
  click("Back to workspaces");
  expect(onBack).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: workspace.name })).toBeVisible();
  expect(screen.queryByRole("button", { name: "Open shared memory" })).toBeNull();
  click("Back to paired hosts");
  expect(onBack).toHaveBeenCalledOnce();
});

it("discovers an authorized measured result and uses only the existing decision route", async () => {
  const fixture = setup();
  await selectWorkspace();
  click("Needs you: Research reviews");
  await screen.findByText(unavailable);
  expect(fixture.requests()).toEqual(["workspace.experiment.list.request"]);

  fixture.grant();
  await page.getByRole("button", { name: "Refresh reviews" }).click();
  fireEvent.click(await screen.findByRole("button", { name: "Review result for Measured result" }));
  await screen.findByText("bytes: 14 (v1)");
  expect(screen.queryByText(idle.title)).toBeNull();
  expect(screen.queryByRole("button", { name: /create experiment|launch/i })).toBeNull();
  await page.getByRole("textbox", { name: "Review reason" }).fill("Verified the measurement");
  await page.getByRole("button", { name: "Keep result" }).click();
  await screen.findByText("No measurements need review.");
  expect(fixture.requests().filter(type => type.endsWith(".decision.request"))).toHaveLength(1);

  fixture.revoke();
  await page.getByRole("button", { name: "Refresh reviews" }).click();
  await screen.findByText(unavailable);
  expect(screen.queryByText("bytes: 14 (v1)")).toBeNull();
  expect(screen.queryByText(definition.title)).toBeNull();
});

it("does not open a replacement run from a stale review row", async () => {
  const fixture = setup();
  fixture.grant();
  await selectWorkspace();
  click("Needs you: Research reviews");
  const row = await screen.findByRole("button", { name: "Review result for Measured result" });
  fixture.replaceRun();
  fireEvent.click(row);
  await screen.findByText("This measurement no longer needs review. Refresh to check for new results.");
  expect(screen.queryByRole("button", { name: "Keep result" })).toBeNull();
  expect(fixture.requests().some(type => type.endsWith(".decision.request"))).toBe(false);
});

it.each([false, true])("invalidates a Swarm after a correlated review (wrong receipt: %s)", async wrongReceipt => {
  const fixture = setup({ runId: "exprun_swarm_1", wrongReceipt });
  fixture.grant();
  await selectWorkspace();
  click("Open Swarms");
  await screen.findByRole("button", { name: "Saved workflow" });
  click("Needs you: Research reviews");
  fireEvent.click(await screen.findByRole("button", { name: "Review result for Measured result" }));
  await page.getByRole("textbox", { name: "Review reason" }).fill("Verified the measurement");
  await page.getByRole("button", { name: "Keep result" }).click();
  if (wrongReceipt) {
    await screen.findByText("The host did not confirm the review. Use Refresh reviews to check the result before trying again.");
    expect(screen.getByRole("button", { name: "Saved workflow" })).toBeVisible();
  } else {
    await screen.findByText("No measurements need review.");
    expect(screen.queryByText("Saved workflow")).toBeNull();
    expect(screen.getByRole("button", { name: "Refresh Swarms" })).toBeVisible();
  }
});

it("drops cached workflows and ignores a late Swarm refresh when Research loses access", async () => {
  const fixture = setup();
  fixture.grant();
  await selectWorkspace();
  click("Open Swarms");
  await screen.findByRole("button", { name: "Saved workflow" });
  fixture.holdSwarmList();
  click("Refresh Swarms");
  fixture.revoke();
  click("Needs you: Research reviews");
  await screen.findByText(unavailable);
  expect(screen.queryByText("Saved workflow")).toBeNull();
  await act(async () => fixture.releaseSwarmList());
  expect(screen.queryByText("Saved workflow")).toBeNull();
});

it("removes active review controls on a Swarm refusal and retains a local draft", async () => {
  const fixture = setup();
  fixture.grant();
  await selectWorkspace();
  click("Open Research");
  await page.getByRole("textbox", { name: "Experiment title" }).fill("Unsubmitted measurement");
  click("Back to workspace options");
  click("Needs you: Research reviews");
  fireEvent.click(await screen.findByRole("button", { name: "Review result for Measured result" }));
  await screen.findByText("bytes: 14 (v1)");
  fixture.revoke();
  click("Open Swarms");
  await screen.findByText(/Swarms are unavailable/);
  expect(screen.queryByText("bytes: 14 (v1)")).toBeNull();
  expect(screen.queryByRole("button", { name: "Keep result" })).toBeNull();
  fixture.grant();
  click("Open Research");
  await expect.element(page.getByRole("textbox", { name: "Experiment title" })).toHaveValue("Unsubmitted measurement");
});

it.each([
  ["hostError", "The host reported an error while saving the review."],
  ["uncertain", "The host did not confirm the review."],
] as const)("explains a decision failure (%s) without claiming that the run changed", async (failure, message) => {
  const fixture = setup({ decisionFailure: failure });
  fixture.grant();
  await selectWorkspace();
  click("Needs you: Research reviews");
  fireEvent.click(await screen.findByRole("button", { name: "Review result for Measured result" }));
  await page.getByRole("textbox", { name: "Review reason" }).fill("Verified the measurement");
  await page.getByRole("button", { name: "Discard result" }).click();
  await screen.findByText(`${message} Use Refresh reviews to check the result before trying again.`);
  expect(screen.getByText("Run status: paused")).toBeVisible();
  expect(screen.getByRole("textbox", { name: "Review reason" })).toHaveValue("Verified the measurement");
  await page.getByRole("button", { name: "Refresh reviews" }).click();
  await screen.findByRole("button", { name: "Review result for Measured result" });
  expect(fixture.requests().filter(type => type.endsWith(".decision.request"))).toHaveLength(1);
});
