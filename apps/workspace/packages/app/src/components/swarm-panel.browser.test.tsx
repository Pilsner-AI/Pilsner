import React from "react";
import { cleanup, render } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { DaemonClient } from "@getpaseo/client";
import type { SwarmInspect, SwarmNodeCommand, SwarmPolicy, SwarmPolicyUpdateInput, SwarmRun } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";

import { SwarmPanel } from "./swarm-panel";
import { comparisonFixture } from "./swarm-review-comparison.fixture";

vi.mock("./swarm-graph-feed", () => ({ startSwarmGraphFeed: () => ({ stop() {} }) }));
beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

it("saves the source and pinned host together before allowing an explicit source dispatch", async () => {
  await page.viewport(390, 844);
  const start = { id: "run", swarmId: "workflow", status: "running", revision: 1, spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now" } satisfies SwarmRun;
  let detail: SwarmInspect = {
    requestId: "snapshot", policyRevision: 1, canManagePolicy: true, runId: null,
    policy: { providerAllowlist: [], hostAllowlist: ["existing-host"], externalDestinations: [], networkAllowed: false, requireTwoPersonR3: false },
    runs: [], approvals: [], attempts: [], artifacts: [], evaluations: [],
    swarm: {
      id: "workflow", workspaceId: "workspace", title: "Paired Rust check", ownerId: "local-owner", createdAt: "now", updatedAt: "now",
      autoApproveThrough: 2, evaluatorRequired: false, budget: { wallClockSeconds: 600, providerBudgetCents: 0, maxParallel: 1, maxChildren: 5, maxDepth: 5 },
      nodes: [{ id: "node", title: "Measure", kind: "experiment", topology: "pairedHosts", riskClass: "r2", maxAttempts: 1, reservedCents: 0,
        requiredArtifacts: [], dependsOn: [], hostId: "destination", experimentId: "exp",
        pairedMeasurement: { workspaceId: "destination-workspace", registrationId: "saved-registration", binding: "a".repeat(64) } }],
    },
  };
  const updateSwarmPolicy = vi.fn(async ({ policy, swarmId, expectedPolicyRevision }: { policy: SwarmPolicy; swarmId: string; expectedPolicyRevision: number }) => {
    detail = { ...detail, policy, policyRevision: expectedPolicyRevision + 1 };
    return { policy, swarmId, policyRevision: detail.policyRevision };
  });
  const controlSwarm = vi.fn(async () => {
    detail = { ...detail, runId: start.id, runs: [start], dispatchableAttemptIds: ["attempt"],
      attempts: [{ id: "attempt", nodeId: "node", runId: start.id, status: "queued", attempt: 1 }] };
    return { accepted: true };
  });
  const commandSwarmNode = vi.fn(async (command: SwarmNodeCommand) => {
    detail = { ...detail, runs: [{ ...start, revision: 2 }], attempts: [{ ...detail.attempts[0], status: "running" }], dispatchableAttemptIds: [] };
    return { ...command, accepted: true, policyRevision: 2, revision: 2 };
  });
  const client = {
    getLastServerInfoMessage: () => ({ pairedSwarmMeasurements: 1, serverId: "source", hostname: "Source" }),
    listSwarms: vi.fn(async () => ({ swarms: [detail.swarm] })),
    fetchAgents: vi.fn(async () => ({ entries: [] })),
    inspectSwarm: vi.fn(async () => detail),
    listHosts: vi.fn(async () => ({ self: { serverId: "source", label: "Source" }, hosts: [
      { serverId: "destination", label: "Orchard", registrationId: "saved-registration", enabled: true, status: "offline" },
    ] })),
    updateSwarmPolicy, controlSwarm, commandSwarmNode,
  } as unknown as DaemonClient;
  render(<SwarmPanel client={client} workspaceId="workspace" connected visible onClose={() => {}} />);
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  await expect.element(button("Allow workflow hosts")).toBeEnabled();
  await expect.element(button("Run")).toBeDisabled();
  await button("Allow workflow hosts").click();
  await expect.element(button("Run")).toBeDisabled();
  await button("Save policy").click();
  expect(updateSwarmPolicy).toHaveBeenCalledOnce();
  expect(updateSwarmPolicy.mock.calls[0][0]).not.toHaveProperty("approval");
  expect(updateSwarmPolicy.mock.calls[0][0].policy.hostAllowlist).toEqual(["existing-host", "source", "destination"]);
  await button("Run").click();
  expect(controlSwarm).toHaveBeenCalledWith(expect.objectContaining({ swarmId: "workflow", action: "run", expectedPolicyRevision: 2 }));
  const dispatch = button("Run paired measurement Measure");
  await expect.element(dispatch).toBeEnabled();
  expect(commandSwarmNode).not.toHaveBeenCalled();
  await dispatch.click();
  await expect.element(page.getByText(/Start Measure on Orchard/)).toBeVisible();
  await button("Confirm measurement on selected host").click();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ action: "dispatch", swarmId: "workflow",
    runId: "run", nodeId: "node", attemptId: "attempt", expectedRunRevision: 1, expectedPolicyRevision: 2 }));
  await expect.element(page.getByText(/review it in Research on that host/)).toBeVisible();
});

const approvalCode = "Ab9_-".repeat(8) + "Z42";
const button = (name: string) => page.getByRole("button", { name, exact: true });

it("hides reviewer reports after inspection is refused and starts a fresh comparison on recovery", async () => {
  const original = comparisonFixture();
  let detail = original;
  let authorized = true;
  const inspectSwarm = vi.fn(async () => {
    if (!authorized) throw new Error("Inspection is no longer authorized");
    return detail;
  });
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "local" }),
    listSwarms: async () => ({ swarms: [original.swarm] }),
    fetchAgents: async () => ({ entries: [] }),
    inspectSwarm,
  } as unknown as DaemonClient;
  render(<SwarmPanel client={client} workspaceId="workspace" connected visible onClose={() => {}} />);
  const selectReviewers = async () => {
    await button("Open comparison").click();
    await button("First reviewer: first / fixture: Fixture A").click();
    await button("Second reviewer: second / fixture: Fixture B").click();
  };
  await selectReviewers();
  const originalReport = page.getByText("The manual has a contents page.", { exact: true });
  const classification = page.getByText("Agreement: both support", { exact: true });
  await expect.element(originalReport).toBeVisible();
  await page.getByRole("textbox", { name: "New control" }).fill("Index");
  await button("Add control").click();
  await button("First reviewer supports Index").click();
  await button("Second reviewer supports Index").click();
  await page.getByRole("textbox", { name: "First reviewer exact quote for Index" }).fill("contents page");
  await page.getByRole("textbox", { name: "Second reviewer exact quote for Index" }).fill("lacks an index");
  await expect.element(classification).toBeVisible();

  authorized = false;
  await expect.element(originalReport, { timeout: 4_000 }).not.toBeInTheDocument();
  await expect.element(classification).not.toBeInTheDocument();

  detail = {
    ...original,
    attempts: original.attempts.map((attempt) => attempt.id === "a"
      ? { ...attempt, reviewerEvidence: "The updated manual has a contents page." }
      : attempt),
  };
  authorized = true;
  await selectReviewers();
  await expect.element(page.getByText("The updated manual has a contents page.", { exact: true })).toBeVisible();
  await expect.element(originalReport).not.toBeInTheDocument();
  await expect.element(classification).not.toBeInTheDocument();
  await expect.element(page.getByRole("textbox", { name: "First reviewer exact quote for Index" })).not.toBeInTheDocument();
}, 15_000);

it("opens only scoped managed agent destinations and clears them after revocation", async () => {
  await page.viewport(390, 844);
  const detail = managedSnapshot();
  let version = 1;
  const listHosts = vi.fn();
  const listSwarmDestinations = vi.fn(async (workspaceId: string) => ({
    workspaceId, requestId: "scope", items: [{ serverId: "destination", registrationId: "registration", label: "Managed orchard" }],
  }));
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "source", pairedSwarmAgents: 1, managedSwarmDestinations: version, swarmHubMeasurements: 1 }),
    listSwarms: vi.fn(async () => ({ swarms: [detail.swarm] })),
    fetchAgents: vi.fn(async () => ({ entries: [] })),
    inspectSwarm: vi.fn(async () => detail), listHosts, listSwarmDestinations,
  } as unknown as DaemonClient;
  const panel = (connected = true) => <SwarmPanel client={client} workspaceId="workspace" connected={connected} visible onClose={() => {}} />;
  const { rerender } = render(panel());
  await button("Add paired agent node").click();
  const destination = button("Choose paired host Managed orchard");
  await expect.element(destination).toBeVisible();
  expect(listSwarmDestinations).toHaveBeenCalledWith("workspace");
  expect(listHosts).not.toHaveBeenCalled();
  await expect.element(button("Add paired measurement node")).not.toBeInTheDocument();
  await expect.element(page.getByRole("textbox", { name: "Hub Research transfer" })).toBeInTheDocument();
  listSwarmDestinations.mockResolvedValue({ workspaceId: "workspace", requestId: "refresh", items: [] });
  await expect.element(destination, { timeout: 10_000 }).not.toBeInTheDocument();
  await expect.element(button("Add paired agent node")).not.toBeInTheDocument();
  version = 2;
  rerender(panel());
  await expect.element(button("Add paired agent node")).not.toBeInTheDocument();
  rerender(panel(false));
  await expect.element(destination).not.toBeInTheDocument();
  expect(listHosts).not.toHaveBeenCalled();
});

function managedSnapshot(): SwarmInspect {
  return {
    requestId: "snapshot", runId: null, policyRevision: 7, canManagePolicy: true, policyApprovalRequired: true,
    runs: [], approvals: [], attempts: [], artifacts: [], evaluations: [],
    policy: { providerAllowlist: [], hostAllowlist: [], externalDestinations: [], networkAllowed: false, requireTwoPersonR3: false },
    swarm: {
      id: "managed-workflow", workspaceId: "workspace", title: "Release checks", ownerId: "owner", createdAt: "now", updatedAt: "now",
      autoApproveThrough: 0, evaluatorRequired: true, budget: { wallClockSeconds: 600, providerBudgetCents: 0, maxParallel: 1, maxChildren: 5, maxDepth: 5 },
      nodes: [{ id: "node", title: "Review release", kind: "review", topology: "local", riskClass: "r2", maxAttempts: 1,
        reservedCents: 0, requiredArtifacts: [], dependsOn: [] }],
    },
  };
}

it("requires a fresh scoped approval to save a reviewed managed policy", async () => {
  let detail = managedSnapshot();
  const resource = "repo/team/swarm_policy_change/managed-workflow/7/" + "a".repeat(64);
  const reviewSwarmChange = vi.fn().mockResolvedValue(resource);
  let reject = true;
  const updateSwarmPolicy = vi.fn(async (input: SwarmPolicyUpdateInput) => {
    if (reject) {
      reject = false;
      throw new Error(`Host echoed ${input.approval}`);
    }
    detail = { ...detail, policy: input.policy, policyRevision: input.expectedPolicyRevision! + 1 };
    return { policy: detail.policy, swarmId: detail.swarm.id, policyRevision: detail.policyRevision };
  });
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "managed-host", hostname: "Managed host" }),
    listSwarms: async () => ({ swarms: [detail.swarm] }),
    fetchAgents: async () => ({ entries: [] }),
    inspectSwarm: async () => detail,
    reviewSwarmChange,
    updateSwarmPolicy,
  } as unknown as DaemonClient;
  const panel = (connected = true, visible = true) =>
    <SwarmPanel client={client} workspaceId="workspace" connected={connected} visible={visible} onClose={() => {}} />;
  const { rerender } = render(panel());
  const approval = page.getByLabelText("One-use policy approval", { exact: true });
  const save = button("Save policy");
  await expect.element(button("Allow network")).toBeEnabled();
  await expect.element(approval).not.toBeInTheDocument();
  await button("Allow network").click();
  await expect.element(page.getByText(/Approve these guardrails for Release checks .* from revision 7/)).toBeVisible();
  await expect.element(approval).toHaveAttribute("type", "password");
  await button("Prepare approval request").click();
  await expect.element(page.getByText(resource)).toBeVisible();
  expect(reviewSwarmChange).toHaveBeenCalledWith("managed-workflow", {
    action: "policy", expectedPolicyRevision: 7, policy: { ...detail.policy, networkAllowed: true },
  });
  expect(updateSwarmPolicy).not.toHaveBeenCalled();
  await approval.fill(approvalCode + "A");
  await expect.element(save).toBeDisabled();
  await approval.fill(approvalCode.replace("-", "="));
  await expect.element(save).toBeDisabled();
  await approval.fill(approvalCode);
  await expect.element(save).toBeEnabled();
  await button("Two-person R3").click();
  await expect.element(page.getByText(resource)).not.toBeInTheDocument();
  await expect.element(approval).toHaveValue("");
  await expect.element(save).toBeDisabled();
  await approval.fill(approvalCode);
  rerender(panel(false));
  await expect.element(approval).not.toBeInTheDocument();
  rerender(panel());
  await expect.element(approval).toHaveValue("");
  await approval.fill(approvalCode);
  rerender(panel(true, false));
  rerender(panel());
  await expect.element(approval).toHaveValue("");
  expect(updateSwarmPolicy).not.toHaveBeenCalled();
  await approval.fill(approvalCode);
  await save.click();
  await expect.element(page.getByText(/Could not confirm the policy update/)).toBeVisible();
  await expect.element(page.getByText(approvalCode, { exact: false })).not.toBeInTheDocument();
  await expect.element(approval).toHaveValue("");
  await expect.element(save).toBeDisabled();
  await approval.fill(approvalCode);
  await save.click();
  await expect.element(approval).not.toBeInTheDocument();
  expect(updateSwarmPolicy).toHaveBeenCalledTimes(2);
  expect(updateSwarmPolicy.mock.calls[1][0]).toEqual({
    swarmId: "managed-workflow", expectedPolicyRevision: 7, approval: approvalCode,
    policy: { ...managedSnapshot().policy, networkAllowed: true, requireTwoPersonR3: true },
  });
});

it("isolates managed overrides by evaluation and omits approval for legacy evaluations", async () => {
  const run = { id: "run", swarmId: "managed-workflow", status: "running", revision: 3, spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now" } satisfies SwarmRun;
  const evaluation = { runId: run.id, nodeId: "node", attemptId: "attempt", passed: false, blocking: true, createdAt: "now" };
  const detail: SwarmInspect = {
    ...managedSnapshot(), runId: run.id, runs: [run],
    attempts: [{ id: "attempt", nodeId: "node", runId: run.id, status: "waiting_evidence", attempt: 1 }],
    evaluations: [
      { ...evaluation, id: "managed-A", rubric: "Managed A", canOverride: true, approvalRequired: true },
      { ...evaluation, id: "managed-B", rubric: "Managed B", canOverride: true, approvalRequired: true },
      { ...evaluation, id: "denied", rubric: "Denied", canOverride: false, approvalRequired: true },
      { ...evaluation, id: "legacy", rubric: "Legacy" },
    ],
  };
  const commandSwarmNode = vi.fn(async (command: SwarmNodeCommand) => {
    if (command.action === "override" && command.approval) throw new Error(`Host echoed ${command.approval}`);
    return { ...command, accepted: true };
  });
  const reviewSwarmChange = vi.fn().mockResolvedValue("repo/team/swarm_override/managed-workflow/run/attempt/managed-A/7/3/" + "b".repeat(64));
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "managed-host", hostname: "Managed host" }),
    listSwarms: async () => ({ swarms: [detail.swarm] }),
    fetchAgents: async () => ({ entries: [] }),
    inspectSwarm: async () => detail,
    reviewSwarmChange,
    commandSwarmNode,
  } as unknown as DaemonClient;
  render(<SwarmPanel client={client} workspaceId="workspace" connected visible onClose={() => {}} />);
  const approvalFor = (rubric: string) => page.getByLabelText(`One-use approval for ${rubric}`, { exact: true });
  const reasonFor = (rubric: string) => page.getByLabelText(`Override reason for ${rubric}`, { exact: true });
  await button("Review evidence for Review release").click();
  await expect.element(button("Override Denied")).not.toBeInTheDocument();
  await button("Override Managed A").click();
  await reasonFor("Managed A").fill("Independent review");
  await button("Prepare approval request").click();
  await expect.element(button("Copy approval request")).toBeVisible();
  expect(reviewSwarmChange).toHaveBeenCalledWith("managed-workflow", { action: "override",
    runId: "run", expectedPolicyRevision: 7, expectedRunRevision: 3, evaluationId: "managed-A", reason: "Independent review" });
  expect(commandSwarmNode).not.toHaveBeenCalled();
  await expect.element(approvalFor("Managed A")).toHaveAttribute("type", "password");
  await expect.element(page.getByText(/Approve Managed A \(managed-A\).*attempt 1 \(attempt\), run run revision 3, policy revision 7/)).toBeVisible();
  await expect.element(button("Record override for Managed A")).toBeDisabled();
  await approvalFor("Managed A").fill(approvalCode);
  await expect.element(button("Record override for Managed A")).toBeEnabled();
  await button("Override Managed B").click();
  await expect.element(button("Copy approval request")).not.toBeInTheDocument();
  await expect.element(approvalFor("Managed A")).not.toBeInTheDocument();
  await expect.element(approvalFor("Managed B")).toHaveValue("");
  await approvalFor("Managed B").fill(approvalCode);
  await button("Cancel override").click();
  await button("Override Managed B").click();
  await expect.element(approvalFor("Managed B")).toHaveValue("");
  await reasonFor("Managed B").fill("Independent review");
  await approvalFor("Managed B").fill(approvalCode);
  await button("Record override for Managed B").click();
  await expect.element(page.getByText(/Could not confirm the evaluation override/)).toBeVisible();
  await expect.element(approvalFor("Managed B")).toHaveValue("");
  await expect.element(page.getByText(approvalCode, { exact: false })).not.toBeInTheDocument();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    action: "override", evaluationId: "managed-B", reason: "Independent review", approval: approvalCode,
    swarmId: "managed-workflow", runId: "run", nodeId: "node", attemptId: "attempt", expectedRunRevision: 3, expectedPolicyRevision: 7,
  }));
  await button("Override Legacy").click();
  await expect.element(approvalFor("Legacy")).not.toBeInTheDocument();
  await reasonFor("Legacy").fill("Legacy review");
  await button("Record override for Legacy").click();
  expect(commandSwarmNode.mock.calls[1][0]).not.toHaveProperty("approval");
});


function scopedReviewSnapshot(): SwarmInspect {
  const base = managedSnapshot();
  const focusedRun = {
    id: "focused-run", swarmId: base.swarm.id, status: "running", revision: 3,
    spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now",
  } satisfies SwarmRun;
  const otherRun = { ...focusedRun, id: "latest-run" };
  const attempt = { id: "exact-attempt", runId: focusedRun.id, nodeId: "node", status: "waiting_evidence", attempt: 2 };
  const approval = {
    id: "focused-approval", runId: focusedRun.id, nodeId: "approval-node", riskClass: "r2",
    action: "dispatch", status: "pending", createdAt: "now", expiresAt: "2099-01-01T00:00:00Z",
    requestedScope: JSON.stringify({ nodeId: "approval-node", attemptId: "approved-attempt", policyRevision: 7,
      topology: "local", kind: "review" }),
  } as const;
  const artifact = {
    id: "artifact", runId: focusedRun.id, nodeId: attempt.nodeId, attemptId: attempt.id,
    kind: "summary", title: "Current attempt notes", digest: "digest", provenance: "fixture", createdAt: "now",
  };
  return {
    ...base, runId: focusedRun.id, runs: [otherRun, focusedRun],
    swarm: { ...base.swarm, ownerId: "local-owner", nodes: [
      { ...base.swarm.nodes[0], title: "Evidence task" },
      { ...base.swarm.nodes[0], id: "approval-node", title: "Approval task" },
      { ...base.swarm.nodes[0], id: "unrelated-node", title: "Unrelated task" },
    ] },
    approvals: [approval, { ...approval, id: "other-approval", runId: otherRun.id },
      { ...approval, id: "resolved-approval", nodeId: "unrelated-node", status: "approved" }],
    attempts: [
      attempt,
      { ...attempt, id: "old-attempt", attempt: 1, status: "failed" },
      { ...attempt, id: "other-node", nodeId: "unrelated-node", status: "queued" },
      { ...attempt, id: "other-run", runId: otherRun.id, nodeId: "unrelated-node" },
    ],
    artifacts: [artifact, { ...artifact, id: "old-artifact", title: "Old attempt notes", attemptId: "old-attempt" },
      { ...artifact, id: "other-run-artifact", title: "Other run notes", runId: otherRun.id }],
  };
}

it("opens the selected run approval without the builder or a self-vote", async () => {
  await page.viewport(390, 844);
  const detail = scopedReviewSnapshot();
  const inspectSwarm = vi.fn(async () => detail);
  const listSwarms = vi.fn();
  const fetchAgents = vi.fn();
  const decideSwarmApproval = vi.fn();
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "source" }),
    inspectSwarm, listSwarms, fetchAgents, decideSwarmApproval,
  } as unknown as DaemonClient;
  const panel = (runId: string) => <SwarmPanel client={client} connected visible workspaceId="workspace"
    reviewTarget={{ subjectId: detail.swarm.id, runId, kind: "swarmApproval" }} onClose={() => {}} />;
  const { rerender } = render(panel("focused-run"));
  await expect.element(page.getByText("Review Swarm approvals")).toBeVisible();
  await expect.element(page.getByRole("heading", { name: "Dispatch approval: Approval task" })).toBeVisible();
  await expect.element(page.getByText(/An independent reviewer must decide/)).toBeVisible();
  for (const name of ["Coordinate agent work", "Agent handoffs", "Evidence task", "Unrelated task", "other-approval"]) {
    await expect.element(page.getByText(name, { exact: true })).not.toBeInTheDocument();
  }
  await expect.element(page.getByRole("button", { name: /^Approve |^Reject / })).not.toBeInTheDocument();
  await expect.element(button("Run")).not.toBeInTheDocument();
  expect(inspectSwarm).toHaveBeenCalledWith(detail.swarm.id, undefined, "focused-run");
  expect(listSwarms).not.toHaveBeenCalled();
  expect(fetchAgents).not.toHaveBeenCalled();
  expect(decideSwarmApproval).not.toHaveBeenCalled();

  rerender(panel("gone-run"));
  await expect.element(page.getByText("This Swarm run is no longer available for review.")).toBeVisible();
  await expect.element(page.getByRole("heading", { name: /Dispatch approval/ })).not.toBeInTheDocument();
  expect(inspectSwarm).toHaveBeenLastCalledWith(detail.swarm.id, undefined, "gone-run");
});

it("shows only the live run's pending attempt evidence and refreshes after evaluation", async () => {
  await page.viewport(1280, 800);
  let detail = scopedReviewSnapshot();
  const inspectSwarm = vi.fn(async () => detail);
  const commandSwarmNode = vi.fn(async (command: SwarmNodeCommand) => {
    detail = {
      ...detail,
      attempts: detail.attempts.map((attempt) => attempt.id === command.attemptId
        ? { ...attempt, status: "completed" } : attempt),
    };
    return { ...command, accepted: true, policyRevision: 7, revision: 4 };
  });
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "source" }), inspectSwarm, commandSwarmNode,
  } as unknown as DaemonClient;
  render(<SwarmPanel client={client} connected visible workspaceId="workspace"
    reviewTarget={{ subjectId: detail.swarm.id, runId: "focused-run", kind: "swarmEvidence" }} onClose={() => {}} />);
  await expect.element(page.getByText(/Run focused-run/)).toBeVisible();
  await expect.element(button("summary: Current attempt notes")).toBeVisible();
  for (const name of ["Approval task", "Unrelated task", "Run latest-run", "Agent handoffs"]) {
    await expect.element(page.getByText(name, { exact: true })).not.toBeInTheDocument();
  }
  for (const name of ["summary: Old attempt notes", "summary: Other run notes", "Save policy", "Run"]) {
    await expect.element(button(name)).not.toBeInTheDocument();
  }
  await page.getByRole("button", { name: "Record evaluation for Evidence task", exact: true }).click();
  await page.getByLabelText("Evaluation rubric").fill("Verified output");
  await page.getByLabelText("Evaluation reason").fill("Read the exact attempt's evidence");
  await button("Pass evaluation").click();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    action: "decideEvaluation", passed: true, swarmId: detail.swarm.id, runId: "focused-run", nodeId: "node",
    attemptId: "exact-attempt", expectedRunRevision: 3, expectedPolicyRevision: 7,
  }));
  await expect.element(page.getByText("No evidence is pending for this Swarm run.")).toBeVisible();
  expect(inspectSwarm.mock.calls.length).toBeGreaterThanOrEqual(2);
  expect(inspectSwarm).toHaveBeenLastCalledWith(detail.swarm.id, undefined, "focused-run");
});

it("only creates a bounded schedule after confirming the unchanged saved Swarm", async () => {
  await page.viewport(390, 844);
  const snapshot = managedSnapshot();
  let detail: SwarmInspect = { ...snapshot, scheduleDefinitionDigest: "a".repeat(64),
    swarm: { ...snapshot.swarm, ownerId: "local-owner" } };
  const scheduleCreate = vi.fn(async () => ({ schedule: { id: "scheduled-workflow" }, error: null }));
  let supported = false;
  const client = {
    getLastServerInfoMessage: () => ({ serverId: "host", hostname: "Owner host", ...(supported ? { swarmSchedules: 1 } : {}) }),
    listSwarms: async () => ({ swarms: [detail.swarm] }),
    fetchAgents: async () => ({ entries: [] }),
    inspectSwarm: async () => detail,
    scheduleCreate,
  } as unknown as DaemonClient;
  const queries = new QueryClient();
  const panel = (connected = true) => <QueryClientProvider client={queries}>
    <SwarmPanel client={client} connected={connected} visible workspaceId="workspace" onClose={() => {}} />
  </QueryClientProvider>;
  const { rerender } = render(panel());
  const open = button("Schedule Swarm");
  const create = button("Create Swarm schedule");
  const confirm = page.getByRole("checkbox", { name: "Confirm frozen Swarm schedule" });
  await expect.element(button("Run")).toBeEnabled();
  await expect.element(open).not.toBeInTheDocument();

  supported = true;
  rerender(panel());
  await expect.element(open).toBeEnabled();
  const title = page.getByRole("textbox", { name: "Swarm name", exact: true });
  await title.fill("Unsaved work");
  await expect.element(open).toBeDisabled();
  await title.fill("New development swarm");
  await open.click();
  await expect.element(create).toBeDisabled();
  await expect.element(page.getByText(/Each trigger queues one run of this frozen workflow/)).toBeVisible();
  await confirm.click();
  await expect.element(create).toBeEnabled();

  detail = { ...detail, scheduleDefinitionDigest: "b".repeat(64) };
  await create.click();
  await expect.poll(() => scheduleCreate.mock.calls.length).toBe(0);
  await expect.element(create).toBeDisabled();
  await expect.element(open).toBeEnabled();
  await expect.element(page.getByText(/This saved Swarm changed/)).toBeVisible();
  await button("Cancel scheduling").click();

  rerender(panel(false));
  await expect.element(open).not.toBeInTheDocument();
  rerender(panel());
  await open.click();
  await confirm.click();
  await create.click();
  expect(scheduleCreate).toHaveBeenCalledExactlyOnceWith({
    requestId: expect.any(String), name: "Release checks", maxRuns: 4, expiresIn: "7d",
    cadence: { type: "every", everyMs: 3_600_000 },
    target: { type: "swarm", workspaceId: "workspace", swarmId: "managed-workflow", targetHostId: "host",
      policyRevision: 7, definitionDigest: "b".repeat(64) },
  });
});
