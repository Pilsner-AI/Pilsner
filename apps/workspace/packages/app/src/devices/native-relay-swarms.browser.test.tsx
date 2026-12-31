import React from "react";
import { act, cleanup, fireEvent, render as renderReact, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { i18n } from "@/i18n/i18next";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SwarmDefinition, SwarmInspect, SwarmRun } from "@getpaseo/protocol/swarm";
import { PairedSwarms } from "./native-relay-swarms";
import type { RelayLink, RelayOperations, RelayReply } from "./native-relay-link-contract";

afterEach(cleanup);

const render = (element: React.ReactElement) =>
  renderReact(element, {
    wrapper: ({ children }) => <I18nextProvider i18n={i18n}>{children}</I18nextProvider>,
  });

const host = {
  registrationId: "registration-a",
  serverId: "host-a",
  label: "Host A",
  enabled: true,
};
const workspace = { id: "workspace-a", name: "Workspace A" };
const node = {
  id: "review",
  title: "Review checks",
  kind: "review",
  dependsOn: [],
  riskClass: "r0",
  maxAttempts: 3,
  requiredArtifacts: [],
  topology: "local",
} as const;

const swarm: SwarmDefinition = {
  id: "swarm-a",
  workspaceId: workspace.id,
  ownerId: "fixture",
  title: "Fixture Swarm",
  nodes: [{ ...node, dependsOn: [], requiredArtifacts: [] }],
  budget: {
    wallClockSeconds: 300,
    providerBudgetCents: 0,
    maxParallel: 1,
    maxChildren: 1,
    maxDepth: 1,
  },
  autoApproveThrough: 0,
  evaluatorRequired: false,
  createdAt: "fixture",
  updatedAt: "fixture",
};

const run: SwarmRun = {
  id: "run-a",
  swarmId: swarm.id,
  status: "running",
  revision: 9,
  spentSeconds: 0,
  spentCents: 0,
  activeChildren: 0,
  createdAt: "fixture",
};
const oldRun = { ...run, id: "run-previous", status: "completed" } as const;
const attempt = {
  id: "attempt-a",
  nodeId: node.id,
  runId: run.id,
  attempt: 2,
  status: "failed",
  failureReason: "Required check failed",
};
const evidence = {
  id: "artifact-a",
  nodeId: node.id,
  runId: run.id,
  attemptId: attempt.id,
  kind: "log",
  title: "Fixture check log",
  provenance: "synthetic-runner",
  digest: "fixture-digest",
  content: "<div>Review this literal text</div>",
  createdAt: "fixture",
};
function detail(spec: Partial<SwarmInspect> = {}) {
  return {
    swarm,
    runId: run.id,
    runs: [run, oldRun],
    policyRevision: 4,
    retryableNodeIds: [node.id],
    policy: {
      providerAllowlist: [],
      hostAllowlist: [],
      networkAllowed: false,
      externalDestinations: [],
      requireTwoPersonR3: true,
    },
    attempts: [
      { ...attempt, id: "attempt-old", attempt: 1, status: "canceled", failureReason: null },
      attempt,
      {
        ...attempt,
        runId: oldRun.id,
        id: "foreign",
        attempt: 3,
        failureReason: "Other run reason",
      },
    ],
    approvals: [],
    artifacts: [
      evidence,
      { ...evidence, id: "foreign-artifact", runId: oldRun.id, title: "Other run log" },
    ],
    evaluations: [
      {
        id: "eval-a",
        nodeId: node.id,
        runId: run.id,
        attemptId: attempt.id,
        rubric: "Verification",
        passed: false,
        blocking: true,
        score: 1,
        reason: "Expected fixture output",
        createdAt: "fixture",
      },
    ],
    ...spec,
  };
}

type Request = { op: "swarm" } & RelayOperations["swarm"]["input"];

function replies(
  inspect = (request: Request["request"]) =>
    detail({
      ...(request.type === "workspace.swarm.inspect.request" && request.runId === oldRun.id
        ? { runId: oldRun.id, artifacts: [], attempts: [] }
        : {}),
    }),
) {
  return vi.fn(async ({ request }: Request): Promise<RelayReply<unknown>> => {
    const { requestId, type } = request;
    switch (type) {
      case "workspace.swarm.list.request":
        return {
          ok: true,
          result: {
            type: "workspace.swarm.list.response",
            payload: { requestId, workspaceId: request.workspaceId, swarms: [swarm] },
          },
        } as const;
      case "workspace.swarm.inspect.request":
        return {
          ok: true,
          result: {
            type: "workspace.swarm.inspect.response",
            payload: { requestId, ...inspect(request) },
          },
        } as const;
      case "workspace.swarm.node.request":
        return {
          ok: true,
          result: { type: "workspace.swarm.node.response", payload: {
            requestId, swarmId: request.swarmId, runId: request.runId,
            nodeId: request.nodeId, attemptId: request.attemptId, accepted: true,
            revision: 10, policyRevision: 4,
          } },
        };
      case "workspace.swarm.draft.request":
        return { ok: false, error: "unavailable" };
      case "workspace.swarm.control.request":
        return {
          ok: true,
          result: {
            type: "workspace.swarm.control.response",
            payload: {
              requestId,
              swarmId: request.swarmId,
              runId: request.runId,
              accepted: true,
              status: "running",
              revision: 10,
              policyRevision: 4,
            },
          },
        } as const;
    }
  });
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const queuedNode = { ...swarm.nodes[0], kind: "experiment" as const, experimentId: "exp-1", hostId: host.serverId };
function ready(spec: Partial<SwarmInspect> = {}) {
  return detail({
    swarm: { ...swarm, nodes: [queuedNode] },
    policy: { ...detail().policy, hostAllowlist: [host.serverId] },
    attempts: [{ ...attempt, status: "queued", failureReason: null }],
    retryableNodeIds: [], dispatchableAttemptIds: [attempt.id], ...spec,
  });
}
async function openQueued(link: ReturnType<typeof replies>) {
  render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
  click("Open Swarms");
  fireEvent.click(await screen.findByRole("button", { name: swarm.title }));
  await screen.findByText("Node status: queued");
}
async function selectRun() {
  click("Open Swarms");
  fireEvent.click(await screen.findByRole("button", { name: swarm.title }));
  await screen.findByText("Node status: failed");
}

describe("paired Swarm review", () => {
  const handoff = {
    nodeId: node.id, attemptId: attempt.id, stage: "failed", handedOffAt: "2026-12-30T08:00:00Z",
  };
  const handoffNotice = "Handoffs are unavailable. Refresh Swarms to check this run and your access.";
  type HandoffInput = { op: "swarmHandoffs" } & RelayOperations["swarmHandoffs"]["input"];
  async function inspectHandoffs(overrides: Record<string, unknown> = {}) {
    const swarmLink = replies(() => detail({ pairedSwarmHandoffs: 1 }));
    const link = vi.fn(async (input: Request | HandoffInput): Promise<RelayReply<unknown>> => {
      if (input.op === "swarm") return swarmLink(input);
      const request = input.request;
      return { ok: true, result: { type: "workspace.swarm.handoffs.response", payload: {
        requestId: request.requestId, workspaceId: workspace.id, swarmId: swarm.id, runId: run.id,
        revision: run.revision, hasMore: false, handoffs: [handoff], ...overrides,
      } } };
    });
    const lost = vi.fn();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} onAccessLost={lost} />);
    await selectRun();
    click("View handoffs");
    return { link, lost };
  }
  it("shows only handoff status for the selected run, then clears the entire panel on revocation", async () => {
    const { link, lost } = await inspectHandoffs({ handoffs: [{ ...handoff, summary: "private handoff" }] });
    await screen.findByRole("heading", { name: "Handoffs" });
    expect(await screen.findByText("Failed")).toBeVisible();
    expect(screen.queryByText("private handoff")).toBeNull();
    expect(link.mock.calls[2][0]).toEqual({ op: "swarmHandoffs", registrationId: host.registrationId, request: {
      type: "workspace.swarm.handoffs.request", requestId: expect.any(String),
      workspaceId: workspace.id, swarmId: swarm.id, runId: run.id, expectedRunRevision: run.revision,
    } });
    link.mockResolvedValueOnce({ ok: false, error: "unavailable" });
    click("Refresh handoffs");
    await screen.findByText(handoffNotice);
    expect(screen.queryByText(swarm.title)).toBeNull();
    expect(screen.queryByText("Handoffs")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();
    expect(lost).toHaveBeenCalledOnce();
  });
  it.each([
    { requestId: "old" }, { workspaceId: "outside" }, { swarmId: "other" }, { runId: oldRun.id },
    { revision: run.revision - 1 }, { handoffs: [{ ...handoff, attemptId: "foreign" }] },
    { handoffs: [{ ...handoff, stage: "completed" }] }, { handoffs: [handoff, handoff] },
  ])("discards a stale or inconsistent handoff %#", async fields => {
    const { lost } = await inspectHandoffs(fields);
    await screen.findByText(handoffNotice);
    expect(screen.queryByText(swarm.title)).toBeNull();
    expect(lost).toHaveBeenCalledOnce();
  });
  it("does not offer handoff reads on older hosts", async () => {
    const link = replies();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    expect(screen.queryByRole("button", { name: "View handoffs" })).toBeNull();
  });

  const template = { ...swarm, ownerId: "local-owner", title: "Current measurements",
    nodes: [{ ...queuedNode, title: "Current README size" }] };
  const eligible = (override: Partial<SwarmInspect> = {}) => detail({
    runs: [oldRun], runId: oldRun.id, attempts: [], pairedRunDefinition: template,
    pairedRunDefinitionDigest: "b".repeat(64),
    policy: { ...detail().policy, allowPairedRunCreation: true, hostAllowlist: [host.serverId] },
    ...override,
  });
  async function openHistory(link: ReturnType<typeof replies>) {
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    click("Open Swarms");
    fireEvent.click(await screen.findByRole("button", { name: swarm.title }));
    await screen.findByText("Swarm run status: completed");
  }

  const draftOffer: NonNullable<SwarmInspect["pairedDraft"]> = {
    version: 1, workspaceId: workspace.id, sourceSwarmId: swarm.id, targetHostId: host.serverId,
    policyRevision: 4, definitionDigest: "d".repeat(64), experimentId: "experiment-a",
    experimentTitle: "README source bytes", nodeId: "measure", nodeTitle: "Count bytes",
    riskClass: "r1", autoApproveThrough: 1, baselineCommit: "a".repeat(40),
    metric: "bytes", wallClockSeconds: 60,
  };
  const draftable = (pairedDraft = draftOffer) => detail({
    runs: [oldRun], runId: oldRun.id, pairedDraft,
    policy: { ...detail().policy, allowPairedDraftCreation: true, hostAllowlist: [host.serverId] },
  });

  it("reviews an exact measurement, dismisses without writing, and accepts only its draft receipt", async () => {
    const link = replies(() => draftable());
    await openHistory(link);
    click("Create measurement draft");
    expect(screen.getByText("Workspace: Workspace A")).toBeVisible();
    expect(screen.getByText("Host: Host A (host-a)")).toBeVisible();
    expect(screen.getByText("Commit: " + draftOffer.baselineCommit)).toBeVisible();
    expect(screen.getByRole("button", { name: "Confirm save draft" })).toBeDisabled();
    click("Dismiss draft review");
    expect(link.mock.calls).toHaveLength(2);

    function review() {
      click("Create measurement draft");
      fireEvent.change(screen.getByRole("textbox", { name: "Draft name" }), { target: { value: "My measurement" } });
    }
    review();
    link.mockResolvedValueOnce({ ok: true, result: { type: "workspace.swarm.draft.response", payload: {} } });
    await act(async () => click("Confirm save draft"));
    await screen.findByText("The host did not confirm the action. Refresh before trying again.");
    // The native pairing sheet is discarded when the app backgrounds.
    cleanup();
    await openHistory(link);
    review();
    link.mockImplementationOnce(async ({ request }) => {
      if (request.type !== "workspace.swarm.draft.request") throw new Error("Unexpected request");
      return { ok: true, result: { type: "workspace.swarm.draft.response", payload: {
        requestId: request.requestId,
        receipt: { ...draftOffer, title: request.title, idempotencyKey: request.idempotencyKey },
        swarm: { ...swarm, id: "swarm-draft", ownerId: "device_a", title: request.title,
          budget: { ...swarm.budget, wallClockSeconds: draftOffer.wallClockSeconds }, autoApproveThrough: 1,
          nodes: [{ ...queuedNode, id: draftOffer.nodeId, title: draftOffer.nodeTitle,
            riskClass: "r1", experimentId: draftOffer.experimentId, maxAttempts: 1 }] },
      } } };
    });
    await act(async () => click("Confirm save draft"));
    await screen.findByText(/Saved My measurement as a draft\. No run was started/);
    const writes = link.mock.calls.flatMap(([{ request }]) =>
      request.type === "workspace.swarm.draft.request" ? [request] : []);
    expect(writes).toHaveLength(2);
    expect(writes[0]).toMatchObject({
      version: 1, workspaceId: workspace.id, sourceSwarmId: swarm.id, targetHostId: host.serverId,
      expectedDefinitionDigest: draftOffer.definitionDigest, expectedPolicyRevision: 4, title: "My measurement",
    });
    expect(writes[0].idempotencyKey).toBe(writes[1].idempotencyKey);
    expect(writes[0].requestId).not.toBe(writes[1].requestId);
    expect(link.mock.calls.some(([{ request }]) => request.type === "workspace.swarm.control.request")).toBe(false);
  });

  it("does not offer a draft reviewed for a different host", async () => {
    const link = replies(() => draftable({ ...draftOffer, targetHostId: "host-b" }));
    await openHistory(link);
    expect(screen.queryByRole("button", { name: "Create measurement draft" })).toBeNull();
  });

  it("queues the current template rather than a historical graph and leaves its measurement idle", async () => {
    let created = false;
    const link = replies(() => created ? ready({ runs: [{ ...run, revision: 10 }] }) : eligible());
    await openHistory(link);
    click("Queue Swarm run");
    expect(screen.getByText(/Queue Current measurements on Host A \(host-a\) under policy revision 4/)).toBeVisible();
    expect(screen.getByText("Current README size")).toBeVisible();
    click("Leave without queueing");
    expect(link.mock.calls).toHaveLength(2);
    click("Queue Swarm run");
    link.mockImplementationOnce(async ({ request }) => {
      created = true;
      return { ok: true, result: { type: "workspace.swarm.control.response", payload: {
        requestId: request.requestId, accepted: true, swarmId: swarm.id, runId: run.id,
        revision: 10, policyRevision: 4, status: "running",
      } } };
    });
    await act(async () => click("Confirm queue run"));
    await screen.findByText("Node status: queued");
    expect(link.mock.calls[2][0].request).toEqual({
      type: "workspace.swarm.control.request", requestId: expect.any(String), action: "run",
      targetHostId: host.serverId, swarmId: swarm.id, expectedPolicyRevision: 4,
      expectedDefinitionDigest: "b".repeat(64), idempotencyKey: expect.any(String),
    });
    expect(link.mock.calls[3][0].request).toMatchObject({ type: "workspace.swarm.inspect.request", runId: run.id });
    expect(link.mock.calls).toHaveLength(4);
    expect(screen.queryByRole("button", { name: "Queue Swarm run" })).toBeNull();
  });

  it("keeps the queue identity after a mismatched receipt and an uncertain response", async () => {
    const link = replies(() => eligible());
    await openHistory(link);
    click("Queue Swarm run");
    link.mockResolvedValueOnce({ ok: true, result: { type: "workspace.swarm.control.response", payload: {
      requestId: "other-request", accepted: true, swarmId: swarm.id, runId: run.id,
      revision: 1, policyRevision: 4, status: "running",
    } } });
    await act(async () => click("Confirm queue run"));
    await screen.findByText("The host did not confirm the action. Refresh before trying again.");
    await act(async () => click("Refresh Swarms"));
    click("Queue Swarm run");
    link.mockResolvedValueOnce({ ok: false, error: "uncertain" });
    await act(async () => click("Confirm queue run"));
    const sent = link.mock.calls.flatMap(([{ request }]) =>
      request.type === "workspace.swarm.control.request" ? [request] : []);
    expect(sent).toHaveLength(2);
    expect(sent[0].idempotencyKey).toBe(sent[1].idempotencyKey);
    expect(sent[0].requestId).not.toBe(sent[1].requestId);
  });

  it.each([
    { pairedRunDefinition: undefined }, { pairedRunDefinitionDigest: undefined },
    { policyRevision: undefined }, { policy: detail().policy },
    { runs: [run, oldRun] },
    { pairedRunDefinition: { ...template, workspaceId: "other" } },
    { pairedRunDefinition: { ...template, ownerId: "device" } },
    { pairedRunDefinition: { ...template, nodes: [{ ...queuedNode, hostId: "other" }] } },
    { pairedRunDefinition: { ...template, nodes: [queuedNode, swarm.nodes[0]] } },
  ])("does not offer an unapproved or active template %#", async spec => {
    const link = replies(() => eligible(spec));
    await openHistory(link);
    expect(screen.queryByRole("button", { name: "Queue Swarm run" })).toBeNull();
    expect(link.mock.calls).toHaveLength(2);
  });

  it("starts only the confirmed remote experiment attempt, then reloads its status", async () => {
    let started = false;
    const link = replies(() => started ? ready({
      attempts: [{ ...attempt, status: "running", failureReason: null }],
      runs: [{ ...run, revision: 10 }], dispatchableAttemptIds: [],
    }) : ready());
    await openQueued(link);
    click("Run Review checks");
    expect(screen.getByText(/Run attempt 2 of .* on Host A \(host-a\)/)).toBeTruthy();
    click("Leave queued");
    expect(link.mock.calls).toHaveLength(2);
    click("Run Review checks");
    started = true;
    await act(async () => click("Confirm run"));
    await screen.findByText("Node status: running");
    expect(link.mock.calls[2][0]).toEqual({
      op: "swarm", registrationId: host.registrationId, request: {
        type: "workspace.swarm.node.request", requestId: expect.any(String), swarmId: swarm.id,
        runId: run.id, nodeId: node.id, attemptId: attempt.id, expectedRunRevision: run.revision,
        expectedPolicyRevision: 4, idempotencyKey: expect.any(String), operation: { action: "dispatch" },
      },
    });
    expect(screen.queryByRole("button", { name: "Run Review checks" })).toBeNull();
    await act(async () => click("Refresh Swarms"));
    expect(link.mock.calls.filter(([item]) => item.request.type === "workspace.swarm.node.request")).toHaveLength(1);
  });

  it.each([
    { dispatchableAttemptIds: undefined },
    { policy: detail().policy },
    { dispatchableAttemptIds: ["other-attempt"] },
    { policyRevision: undefined },
    { swarm: { ...swarm, nodes: [{ ...queuedNode, hostId: "other-host" }] } },
    { swarm: { ...swarm, nodes: [{ ...queuedNode, provider: "codex" }] } },
    { attempts: [{ ...attempt, status: "queued" }, { ...attempt, id: "newer", status: "queued", attempt: 3 }] },
  ])("does not offer unbound or stale dispatch %#", async spec => {
    const link = replies(() => ready(spec));
    await openQueued(link);
    expect(screen.queryByRole("button", { name: "Run Review checks" })).toBeNull();
    expect(link.mock.calls).toHaveLength(2);
  });

  it("rejects a receipt for another attempt and retains the action key after refresh", async () => {
    const link = replies(() => ready());
    await openQueued(link);
    click("Run Review checks");
    link.mockImplementationOnce(async input => {
      const reply = await replies()(input);
      if (!reply.ok || input.request.type !== "workspace.swarm.node.request") throw new Error("wrong command");
      const result = reply.result as { payload: { attemptId: string } };
      result.payload.attemptId = "other-attempt";
      return reply;
    });
    await act(async () => click("Confirm run"));
    await screen.findByText("The host did not confirm the action. Refresh before trying again.");
    await act(async () => click("Refresh Swarms"));
    expect(link.mock.calls).toHaveLength(5);
    click("Run Review checks");
    link.mockResolvedValueOnce({ ok: false, error: "uncertain" });
    await act(async () => click("Confirm run"));
    const original = link.mock.calls[2][0].request;
    const repeated = link.mock.calls[5][0].request;
    if (original.type !== "workspace.swarm.node.request" || repeated.type !== original.type) throw new Error("wrong command");
    expect(repeated.idempotencyKey).toBe(original.idempotencyKey);
    expect(repeated.requestId).not.toBe(original.requestId);
  });
  it("shows selected-run evidence as compact expandable text, without authoring operations", async () => {
    const link = replies();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    expect(screen.getByText("Failure: Required check failed")).toBeTruthy();
    expect(screen.queryByText("Attempt 1: canceled")).toBeNull();
    expect(screen.queryByText("Provenance: synthetic-runner")).toBeNull();

    click("Review evidence for Review checks");
    expect(screen.getByText("Attempt 1: canceled")).toBeTruthy();
    expect(screen.getByText("Verification: Failed (blocking)")).toBeTruthy();
    expect(screen.getByText("Score: 1")).toBeTruthy();
    expect(screen.getByText("Expected fixture output")).toBeTruthy();
    expect(screen.queryByText("Other run reason")).toBeNull();
    expect(screen.queryByRole("button", { name: "Inspect artifact Other run log" })).toBeNull();
    click("Inspect artifact Fixture check log");
    expect(screen.getByText("Provenance: synthetic-runner")).toBeTruthy();
    expect(screen.getByText("Digest: fixture-digest")).toBeTruthy();
    expect(screen.getByText("<div>Review this literal text</div>")).toBeTruthy();
    expect(
      screen.queryByRole("button", { name: /dispatch|reassign|approve|policy|override/i }),
    ).toBeNull();
    expect(link.mock.calls).toHaveLength(2);
  });

  it("explains a discarded experiment and keeps its original failure in attempt evidence", async () => {
    const failureReason = `Experiment exprun_swarm_${attempt.id}: ended with Discarded`;
    const link = replies(() => detail({
      swarm: { ...swarm, nodes: [{ ...swarm.nodes[0], kind: "experiment", experimentId: "exp-a" }] },
      attempts: [{ ...attempt, failureReason }],
    }));
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    expect(screen.getByText("1 node")).toBeTruthy();
    expect(screen.getByText("Failure: The experiment result was discarded.")).toBeTruthy();
    expect(screen.queryByText(failureReason)).toBeNull();
    click("Review evidence for Review checks");
    expect(screen.getByText(failureReason)).toBeTruthy();
  });

  it.each([
    { retryableNodeIds: undefined },
    { retryableNodeIds: ["different-node"] },
    { attempts: [{ ...attempt, attempt: node.maxAttempts }] },
    { runs: [{ ...run, status: "paused" as const }] },
  ])("hides retry when the selected node or run is not eligible", async (spec) => {
    const link = replies(() => detail(spec));
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();
    expect(link.mock.calls).toHaveLength(2);
  });

  it("binds a confirmed retry and reuses the same key after an uncertain reply and refresh", async () => {
    const link = replies();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    click("Retry Review checks");
    expect(link.mock.calls).toHaveLength(2);
    click("Keep failed attempt");
    expect(link.mock.calls).toHaveLength(2);

    click("Retry Review checks");
    link.mockResolvedValueOnce({ ok: false, error: "uncertain" });
    click("Confirm retry");
    await screen.findByText("The host did not confirm the action. Refresh before trying again.");
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();
    const first = link.mock.calls[2]?.[0];
    expect(first).toMatchObject({
      op: "swarm",
      registrationId: host.registrationId,
      request: {
        type: "workspace.swarm.control.request",
        action: "retry",
        nodeId: node.id,
        swarmId: swarm.id,
        runId: run.id,
        expectedRunRevision: 9,
        expectedPolicyRevision: 4,
        idempotencyKey: expect.any(String),
      },
    });
    await waitFor(() =>
      expect(
        (screen.getByRole("button", { name: "Refresh Swarms" }) as HTMLButtonElement).disabled,
      ).toBe(false),
    );
    await act(async () => click("Refresh Swarms"));
    await act(async () => click("Retry Review checks"));
    link.mockImplementationOnce(replies().getMockImplementation()!).mockImplementationOnce(
      replies(() =>
        detail({
          runs: [{ ...run, revision: 10 }, oldRun],
          attempts: [{ ...attempt, status: "queued" }],
          retryableNodeIds: [],
        }),
      ).getMockImplementation()!,
    );
    await act(async () => click("Confirm retry"));
    await screen.findByText("Node status: queued");
    const retry = link.mock.calls[5]?.[0];
    expect(retry?.request).toMatchObject({
      type: "workspace.swarm.control.request",
      action: "retry",
      nodeId: node.id,
      idempotencyKey:
        first?.request.type === "workspace.swarm.control.request"
          ? first.request.idempotencyKey
          : undefined,
    });
  });

  it("refuses stale inspection data after an acknowledged retry", async () => {
    const link = replies();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    await selectRun();
    click("Retry Review checks");
    await act(async () => click("Confirm retry"));
    await screen.findByText("The host did not confirm the action. Refresh before trying again.");
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();
    expect(
      link.mock.calls.filter(([item]) => item.request.type === "workspace.swarm.control.request"),
    ).toHaveLength(1);
  });

  it("discards mismatched inspection request IDs before showing any evidence", async () => {
    const link = replies();
    render(<PairedSwarms host={host} workspace={workspace} link={link as RelayLink} />);
    click("Open Swarms");
    const open = await screen.findByRole("button", { name: swarm.title });
    link.mockResolvedValueOnce({
      ok: true,
      result: {
        type: "workspace.swarm.inspect.response",
        payload: { requestId: "some-other-request", ...detail() },
      },
    });
    await act(async () => fireEvent.click(open));
    await screen.findByText(
      "Swarms are unavailable on this connection. Ask the workspace owner to grant access.",
    );
    expect(screen.queryByText("Node status: failed")).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();
  });

  it("clears confirmation on run changes and discards old host results", async () => {
    const primary = replies();
    const other = replies();
    const view = render(
      <PairedSwarms host={host} workspace={workspace} link={primary as RelayLink} />,
    );
    await selectRun();
    click("Retry Review checks");
    click("completed run 2");
    await screen.findByText("Swarm run status: completed");
    expect(screen.queryByRole("button", { name: "Confirm retry" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Retry Review checks" })).toBeNull();

    let release!: (value: Awaited<ReturnType<typeof primary>>) => void;
    primary.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = resolve;
        }),
    );
    click("running run 1");
    view.rerender(
      <PairedSwarms
        host={{ ...host, registrationId: "registration-b", serverId: "host-b" }}
        workspace={workspace}
        link={other as RelayLink}
      />,
    );
    const stale = primary.mock.calls.at(-1)![0];
    await act(async () => release(await other(stale)));
    expect(screen.getByRole("button", { name: "Open Swarms" })).toBeTruthy();
    expect(screen.queryByText("Node status: failed")).toBeNull();
    expect(screen.queryByRole("button", { name: "Confirm retry" })).toBeNull();
    expect(primary.mock.calls.every(([item]) => item.registrationId === host.registrationId)).toBe(
      true,
    );
  });
});
