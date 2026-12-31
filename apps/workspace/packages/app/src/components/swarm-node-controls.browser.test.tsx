import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { SwarmInspect, SwarmNode, SwarmRun } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { I18nextProvider } from "react-i18next";
import { i18n } from "@/i18n/i18next";
import { SwarmNodeControls } from "./swarm-node-controls";

beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

const run: SwarmRun = { id: "run-1", swarmId: "swarm-1", status: "running", revision: 4, spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now" };
const node: SwarmNode = { id: "analyze", kind: "analysis", title: "Inspect source", riskClass: "r1", maxAttempts: 2, dependsOn: [], topology: "local", requiredArtifacts: ["trace"] };
const attempt = { id: "exact-attempt", nodeId: node.id, runId: run.id, attempt: 1, status: "waiting_evidence" };
const snapshot: SwarmInspect = {
  requestId: "request", runId: run.id, policyRevision: 2,
  swarm: { id: run.swarmId, workspaceId: "workspace", ownerId: "owner", title: "Test swarm", nodes: [node], budget: { maxDepth: 16, maxChildren: 64, maxParallel: 2, wallClockSeconds: 600, providerBudgetCents: 0 }, evaluatorRequired: true, autoApproveThrough: 1, createdAt: "now", updatedAt: "now" },
  runs: [run], attempts: [attempt], approvals: [], artifacts: [],
  policy: { providerAllowlist: [], hostAllowlist: [], externalDestinations: [], networkAllowed: false, requireTwoPersonR3: false },
  evaluations: [{ id: "eval-block", runId: run.id, nodeId: node.id, attemptId: attempt.id, rubric: "Reproduce", passed: false, blocking: true, createdAt: "now" },
    { id: "eval-second", runId: run.id, nodeId: node.id, attemptId: attempt.id, rubric: "Review behavior", passed: false, blocking: true, createdAt: "now" }],
};

it("routes reviewed evidence and override to the exact attempt on a compact viewport", async () => {
  await page.viewport(390, 844);
  const onCommand = vi.fn().mockResolvedValue(true);
  const component = (detail: SwarmInspect) => <SwarmNodeControls node={node} run={run} detail={detail} writable onCommand={onCommand} onRetry={() => {}} />;
  const { rerender } = render(component(snapshot));
  const review = page.getByRole("button", { name: "Review evidence for Inspect source" });
  (review.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await page.getByRole("button", { name: "Submit artifact for Inspect source" }).click();
  await page.getByRole("button", { name: "Artifact kind trace" }).click();
  await page.getByRole("textbox", { name: "Artifact title" }).fill("Reproduction trace");
  await page.getByRole("textbox", { name: "Artifact content" }).fill("Observed two calls");
  await page.getByRole("button", { name: "Save artifact" }).click();
  expect(onCommand).toHaveBeenCalledWith(attempt, { action: "submitArtifact", kind: "trace", title: "Reproduction trace", content: "Observed two calls" });

  await page.getByRole("button", { name: "Override Reproduce" }).click();
  await expect.element(page.getByRole("button", { name: "Record override for Reproduce" })).toBeDisabled();
  await page.getByRole("textbox", { name: "Override reason for Reproduce" }).fill("Independent review of the saved trace");
  await page.getByRole("button", { name: "Record override for Reproduce" }).click();
  expect(onCommand).toHaveBeenLastCalledWith(attempt, { action: "override", evaluationId: "eval-block", reason: "Independent review of the saved trace" });

  rerender(component({ ...snapshot, evaluations: snapshot.evaluations.map((item) => item.id === "eval-block" ? { ...item, overridden: true } : item) }));
  await expect.element(page.getByRole("button", { name: "Override Reproduce" })).not.toBeInTheDocument();
  await page.getByRole("button", { name: "Override Review behavior" }).click();
  await expect.element(page.getByRole("button", { name: "Record override for Review behavior" })).toBeDisabled();
  await page.getByRole("textbox", { name: "Override reason for Review behavior" }).fill("Behavior is confirmed by a second run");
  await page.getByRole("button", { name: "Record override for Review behavior" }).click();
  expect(onCommand).toHaveBeenLastCalledWith(attempt, { action: "override", evaluationId: "eval-second", reason: "Behavior is confirmed by a second run" });
});

it("does not offer dispatch on a host without a Swarm adapter or retry at the cap", async () => {
  const unavailable = { ...node, topology: "hub" as const, agentId: "agent" };
  const state = { ...snapshot, attempts: [{ ...attempt, attempt: 2, status: "failed" }] };
  const onCommand = vi.fn().mockResolvedValue(true);
  render(<SwarmNodeControls node={unavailable} run={run} detail={state} writable onCommand={onCommand} onRetry={() => {}} />);
  await expect.element(page.getByText("This host topology has no Swarm dispatch adapter.")).toBeInTheDocument();
  await expect.element(page.getByRole("button", { name: "Dispatch Inspect source" })).not.toBeInTheDocument();
  await expect.element(page.getByRole("button", { name: "Retry Inspect source" })).not.toBeInTheDocument();
});

it("drops a managed override approval when the run or policy revision changes", async () => {
  const command = vi.fn().mockResolvedValue(true);
  const component = (runRevision: number, policyRevision: number) => (
    <SwarmNodeControls node={node} run={{ ...run, revision: runRevision }}
      detail={{ ...snapshot, policyRevision, evaluations: [{ ...snapshot.evaluations[0], canOverride: true, approvalRequired: true }] }}
      writable onCommand={command} onRetry={() => {}} />
  );
  const { rerender } = render(component(4, 2));
  const select = page.getByRole("button", { name: "Override Reproduce" });
  const record = page.getByRole("button", { name: "Record override for Reproduce" });
  const approval = page.getByLabelText("One-use approval for Reproduce", { exact: true });
  const reason = page.getByRole("textbox", { name: "Override reason for Reproduce" });
  const enter = async () => {
    await select.click();
    await reason.fill("Checked this result independently");
    await approval.fill("a".repeat(43));
    await expect.element(record).toBeEnabled();
  };
  await page.getByRole("button", { name: "Review evidence for Inspect source" }).click();
  await enter();
  rerender(component(5, 2));
  await expect.element(record).not.toBeInTheDocument();
  await enter();
  rerender(component(5, 3));
  await expect.element(record).not.toBeInTheDocument();
  await select.click();
  await expect.element(approval).toHaveValue("");
  await expect.element(record).toBeDisabled();
  expect(command).not.toHaveBeenCalled();
});

it("offers only the paired retry and drops confirmation when the run changes", async () => {
  await page.viewport(390, 844);
  const retry = vi.fn();
  const command = vi.fn();
  const component = (revision: number, eligible: string[]) => (
    <SwarmNodeControls node={node} run={{ ...run, revision }}
      detail={{ ...snapshot, attempts: [{ ...attempt, status: "failed" }], retryableNodeIds: eligible }}
      writable={false} pairedRetry onCommand={command} onRetry={retry} />
  );
  const { rerender } = render(component(4, []));
  const request = page.getByRole("button", { name: "Retry Inspect source" });
  const confirm = page.getByRole("button", { name: "Confirm retry of Inspect source" });
  await expect.element(request).not.toBeInTheDocument();
  rerender(component(4, [node.id]));
  await request.click();
  await expect.element(confirm).toBeInTheDocument();
  rerender(component(5, [node.id]));
  await expect.element(confirm).not.toBeInTheDocument();
  expect(retry).not.toHaveBeenCalled();
  await request.click();
  await confirm.click();
  expect(retry).toHaveBeenCalledOnce();
  expect(command).not.toHaveBeenCalled();
  await expect.element(page.getByRole("button", { name: "Dispatch Inspect source" })).not.toBeInTheDocument();
});

it("binds paired start to the selected host, policy and queued attempt on a compact display", async () => {
  await page.viewport(360, 780);
  const command = vi.fn().mockResolvedValue(true);
  const experiment = { ...node, kind: "experiment" as const, hostId: "host-a", experimentId: "exp-a" };
  const queued = { ...attempt, status: "queued" };
  const view = (serverId: string, policyRevision: number) => (
    <I18nextProvider i18n={i18n}>
      <SwarmNodeControls node={experiment} run={run}
        detail={{ ...snapshot, policyRevision, attempts: [queued], dispatchableAttemptIds: [attempt.id],
          policy: { ...snapshot.policy, hostAllowlist: ["host-a"] } }}
        writable={false} pairedDestination={{ serverId, hostname: "Orchard" }}
        onCommand={command} onRetry={() => {}} />
    </I18nextProvider>
  );
  const { rerender } = render(view("host-b", 2));
  const start = page.getByRole("button", { name: "Run Inspect source" });
  const confirm = page.getByRole("button", { name: "Confirm run" });
  await expect.element(start).not.toBeInTheDocument();
  rerender(view("host-a", 2));
  (start.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByText(/Run attempt 1 of .* on Orchard \(host-a\)/)).toBeVisible();
  rerender(view("host-a", 3));
  await expect.element(confirm).not.toBeInTheDocument();
  await start.click();
  await page.getByRole("button", { name: "Leave queued" }).click();
  expect(command).not.toHaveBeenCalled();
  await start.click();
  await confirm.click();
  expect(command).toHaveBeenCalledExactlyOnceWith(queued, { action: "dispatch" });
});

it("requires source-owned confirmation for the pinned measurement and drops it when scope changes", async () => {
  await page.viewport(390, 844);
  const command = vi.fn().mockResolvedValue(true);
  const measurement: SwarmNode = { ...node, title: "Rust check", kind: "experiment", riskClass: "r3", topology: "pairedHosts",
    maxAttempts: 1, requiredArtifacts: [], reservedCents: 0, hostId: "alpha", experimentId: "research-1",
    pairedMeasurement: { workspaceId: "workspace", registrationId: "alpha-registration", binding: "a".repeat(64) } };
  const queued = { ...attempt, status: "queued" };
  const destination = { sourceId: "source", serverId: "alpha", label: "Orchard", registrationId: "alpha-registration" };
  const view = ({ approved = true, sourceAllowed = true, revision = 2, registrationId = destination.registrationId, status = "queued" } = {}) => (
    <SwarmNodeControls node={measurement} run={run} writable
      measurementDestination={{ ...destination, registrationId }}
      detail={{ ...snapshot, swarm: { ...snapshot.swarm, nodes: [measurement] }, attempts: [{ ...queued, status }],
        policyRevision: revision, dispatchableAttemptIds: [attempt.id],
        policy: { ...snapshot.policy, hostAllowlist: sourceAllowed ? ["source", "alpha"] : ["alpha"] },
        approvals: approved ? [] : [{ id: "approval", runId: run.id, nodeId: measurement.id, riskClass: "r3", status: "pending",
          action: "dispatch", requestedScope: "alpha", createdAt: "now", expiresAt: "later" }] }}
      onCommand={command} onRetry={() => {}} />
  );
  const { rerender } = render(view({ approved: false }));
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const request = button("Run paired measurement Rust check");
  const confirm = button("Confirm measurement on selected host");
  await expect.element(request).not.toBeInTheDocument();
  rerender(view({ sourceAllowed: false }));
  await expect.element(request).not.toBeInTheDocument();
  rerender(view({ registrationId: "replacement" }));
  await expect.element(request).not.toBeInTheDocument();
  rerender(view());
  await expect.element(button("Record manual handoff for Rust check")).not.toBeInTheDocument();
  await request.click();
  await expect.element(page.getByText("Start Rust check on Orchard (alpha)?")).toBeVisible();
  rerender(view({ revision: 3 }));
  await expect.element(confirm).not.toBeInTheDocument();
  expect(command).not.toHaveBeenCalled();
  await request.click();
  await confirm.click();
  expect(command).toHaveBeenCalledExactlyOnceWith(queued, { action: "dispatch" });
  rerender(view({ revision: 3, status: "running" }));
  await expect.element(page.getByText(/review it in Research on that host\. Keep there/)).toBeVisible();
  await expect.element(request).not.toBeInTheDocument();
});
