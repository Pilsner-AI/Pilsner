import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { DaemonClient } from "@getpaseo/client";
import type { SwarmDefinition, SwarmInspect, SwarmNode, SwarmNodeCommand, SwarmPolicyUpdateInput, SwarmRun } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { SwarmPanel } from "./swarm-panel";

vi.mock("./swarm-graph-feed", () => ({ startSwarmGraphFeed: () => ({ stop() {} }) }));
beforeEach(async () => { vi.stubGlobal("React", React); await page.viewport(390, 844); });
afterEach(cleanup);

const button = (name: string) => page.getByRole("button", { name, exact: true });
const binding = "a".repeat(64);
const localPrompt = "Check the recorded release test results.";
const localNode: SwarmNode = { id: "agent-node", title: "Review release", kind: "review", topology: "local",
  agentId: "fixed-agent", provider: "mock", riskClass: "r2", maxAttempts: 1, reservedCents: 15, prompt: localPrompt,
  dependsOn: [], requiredArtifacts: [] };
const { prompt: _localPrompt, ...publishedNode } = localNode;
const requestedNode: SwarmNode = { ...publishedNode, topology: "pairedHosts", hostId: "destination",
  pairedAgent: { workspaceId: "destination-workspace", registrationId: "pinned-pair", swarmId: "destination-workflow", binding } };
const snapshot = (node: SwarmNode): SwarmInspect => ({
  requestId: "snapshot", runId: null, policyRevision: 1, canManagePolicy: true, runs: [], attempts: [], approvals: [], artifacts: [], evaluations: [],
  policy: { providerAllowlist: [], hostAllowlist: ["existing-host"], externalDestinations: ["existing-service"],
    networkAllowed: true, requireTwoPersonR3: true, allowPairedDraftCreation: true },
  swarm: {
    id: "workflow", workspaceId: "workspace", title: "Release workflow", ownerId: "local-owner", nodes: [node],
    evaluatorRequired: false, autoApproveThrough: 2, createdAt: "now", updatedAt: "now",
    budget: { wallClockSeconds: 600, providerBudgetCents: 100, maxParallel: 1, maxChildren: 5, maxDepth: 5 },
  },
});
const run: SwarmRun = { id: "run", swarmId: "workflow", status: "running", revision: 1, spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now" };
const attempt = { id: "attempt", runId: run.id, nodeId: localNode.id, status: "queued", attempt: 1 };
const directory = { self: { serverId: "source" }, hosts: [{ serverId: "destination", registrationId: "pinned-pair", label: "Orchard", enabled: true, status: "online" }] };

function fixture(initial: SwarmInspect, info: object) {
  let detail = initial;
  const updateSwarmPolicy = vi.fn(async (input: SwarmPolicyUpdateInput) => {
    detail = { ...detail, policy: input.policy, policyRevision: (input.expectedPolicyRevision ?? 0) + 1 };
    return { swarmId: input.swarmId, policy: detail.policy, policyRevision: detail.policyRevision };
  });
  const createSwarm = vi.fn(async (definition: SwarmDefinition) => ({ swarm: definition }));
  const controlSwarm = vi.fn(async () => {
    detail = { ...detail, runId: run.id, runs: [run], attempts: [attempt], dispatchableAttemptIds: [attempt.id] };
    return { accepted: true };
  });
  const commandSwarmNode = vi.fn(async (command: SwarmNodeCommand) => {
    detail = { ...detail, runs: [{ ...run, revision: 2 }], attempts: [{ ...attempt, status: "running" }], dispatchableAttemptIds: [],
      pairedAgentStates: [{ attemptId: attempt.id, stage: "starting" }] };
    return { ...command, accepted: true, policyRevision: detail.policyRevision, revision: 2 };
  });
  const listSwarmAgents = vi.fn(async () => ({ requestId: "list", workspaceId: "workspace", serverId: "destination", registrationId: "pinned-pair",
    items: [{ ...requestedNode, workspaceId: "destination-workspace", swarmId: "destination-workflow", binding, prompt: "ignored fixture extra" }] }));
  const client = { getLastServerInfoMessage: () => info, listSwarms: async () => ({ swarms: [detail.swarm] }),
    fetchAgents: async () => ({ entries: [{ agent: { workspaceId: "workspace", id: "fixed-agent", title: "Release reviewer", provider: "mock" } }] }),
    inspectSwarm: async () => detail, listHosts: async () => directory, updateSwarmPolicy, createSwarm, controlSwarm, commandSwarmNode, listSwarmAgents } as unknown as DaemonClient;
  return { client, updateSwarmPolicy, createSwarm, controlSwarm, commandSwarmNode, listSwarmAgents };
}
const panel = (client: DaemonClient) => <SwarmPanel client={client} workspaceId="workspace" connected visible onClose={() => {}} />;

it.each([390, 1440])("pins an exact signed Research offer at %i px without opening other routes", async (width) => {
  await page.viewport(width, 844);
  const { client, createSwarm } = fixture(snapshot(localNode), { serverId: "source", managedResearchDestinations: 1 });
  const listManagedResearchDestinations = vi.fn(async () => ({ workspaceId: "workspace",
    items: [{ serverId: "destination", registrationId: "pinned-pair", label: "Orchard" }] }));
  const listManagedResearchOffers = vi.fn(async () => ({ workspaceId: "workspace", serverId: "destination",
    registrationId: "pinned-pair", items: [{ experimentId: "experiment", workspaceId: "destination-workspace",
      title: "Frozen committed bytes", baselineCommit: "a".repeat(40), binding }] }));
  const listHosts = vi.fn();
  const listSwarmAgents = vi.fn();
  const resolveSwarmHubTarget = vi.fn();
  render(panel(Object.assign(client, { listManagedResearchDestinations, listManagedResearchOffers,
    listHosts, listSwarmAgents, resolveSwarmHubTarget })));
  await button("Add paired measurement node").click();
  await button("Choose paired host Orchard").click();
  await button("Add Frozen committed bytes from Orchard").click();
  await expect.element(page.getByText(/Pinned to Orchard/)).toBeVisible();
  const capture = (import.meta as { env?: Record<string, string | undefined> }).env?.VITE_MANAGED_RESEARCH_SCREENSHOTS;
  if (capture === "1") {
    await page.screenshot({ path: ".vitest/managed-research-" + width + ".png" });
  }
  await button("Create visual DAG").click();
  await expect.poll(() => createSwarm.mock.calls.length).toBe(1);
  expect(createSwarm.mock.calls[0][0].nodes.find(node => node.pairedMeasurement)).toMatchObject({
    maxAttempts: 1, hostId: "destination", experimentId: "experiment", kind: "experiment", riskClass: "r2",
    pairedMeasurement: { managed: true, binding, workspaceId: "destination-workspace", registrationId: "pinned-pair" },
  });
  expect(listManagedResearchOffers).toHaveBeenCalledTimes(2);
  expect(listHosts).not.toHaveBeenCalled();
  expect(listSwarmAgents).not.toHaveBeenCalled();
  expect(resolveSwarmHubTarget).not.toHaveBeenCalled();
});

it("rechecks and pins an offered agent without copying work instructions", async () => {
  const { client, listSwarmAgents, createSwarm } = fixture(snapshot(localNode), { serverId: "source", pairedSwarmAgents: 1 });
  render(panel(client));
  await button("Add paired agent node").click();
  await button("Choose paired host Orchard").click();
  await expect.element(page.getByText(/Workflow destination-workflow.*15/)).toBeVisible();
  await button("Add Review release from Orchard").click();
  await expect.element(page.getByText(/Pinned to Orchard/)).toBeVisible();
  expect(listSwarmAgents).toHaveBeenCalledTimes(2);
  expect(listSwarmAgents).toHaveBeenLastCalledWith("workspace", "destination");
  await expect.element(page.getByRole("button", { name: /Node settings for .*Review release/ })).not.toBeInTheDocument();
  await button("Create visual DAG").click();
  await expect.poll(() => createSwarm.mock.calls.length).toBe(1);
  const saved = createSwarm.mock.calls[0][0].nodes.find(node => node.pairedAgent);
  expect(saved).toEqual(expect.objectContaining({ kind: "review", riskClass: "r2", reservedCents: 15, maxAttempts: 1,
    hostId: "destination", provider: "mock", agentId: "fixed-agent", pairedAgent: requestedNode.pairedAgent }));
  expect(saved).not.toHaveProperty("prompt");
  expect(saved).not.toHaveProperty("experimentId");
  expect(saved).not.toHaveProperty("pairedMeasurement");
});

it("creates a single local agent offer template with the owner's own instructions", async () => {
  const { client, createSwarm } = fixture(snapshot(localNode), { serverId: "destination", pairedSwarmAgents: 1 });
  render(panel(client));
  await button("Use local agent offer template").click();
  await expect.element(page.getByRole("heading", { name: "Draft graph · 1 node" })).toBeVisible();
  await button("Assign Release reviewer to 1. Review").click();
  await page.getByRole("textbox", { name: "Work instructions for 1. Review" }).fill(localPrompt);
  await button("Create visual DAG").click();
  await expect.poll(() => createSwarm.mock.calls.length).toBe(1);
  const [node] = createSwarm.mock.calls[0][0].nodes;
  expect(node).toMatchObject({ kind: "review", topology: "local", riskClass: "r2", maxAttempts: 1,
    agentId: "fixed-agent", provider: "mock", reservedCents: 0, prompt: localPrompt, dependsOn: [] });
  expect(node).not.toHaveProperty("hostId");
  expect(node).not.toHaveProperty("pairedAgent");
});

it("requires saved source guardrails and confirms a request for the exact attempt", async () => {
  const { client, updateSwarmPolicy, commandSwarmNode, controlSwarm } = fixture(snapshot(requestedNode), { serverId: "source", pairedSwarmAgents: 1 });
  render(panel(client));
  await expect.element(button("Run")).toBeDisabled();
  await button("Allow paired agent hosts").click();
  await button("Allow provider mock").click();
  await expect.element(button("Run")).toBeDisabled();
  await button("Save policy").click();
  expect(updateSwarmPolicy).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ policy: expect.objectContaining({
    providerAllowlist: ["mock"], hostAllowlist: ["existing-host", "source", "destination"], externalDestinations: ["existing-service"], allowPairedDraftCreation: true,
  }) }));
  await button("Run").click();
  expect(controlSwarm).toHaveBeenCalledOnce();
  const review = button("Request agent work for Review release");
  await expect.element(review).toBeEnabled();
  (review.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByRole("heading", { name: "Send a request to the destination owner?" })).toHaveFocus();
  await expect.element(page.getByText(/Destination: Orchard/)).toBeVisible();
  await expect.element(page.getByText(/Provider: mock.*15 cents reserved/)).toBeVisible();
  await expect.element(page.getByText(/Risk R2/)).toBeVisible();
  await expect.element(page.getByText(/Destination workflow:/)).not.toBeInTheDocument();
  await button("Show exact identifiers").click();
  await expect.element(page.getByText("Destination workflow: destination-workflow")).toBeVisible();
  await button("Go back").click();
  await expect.element(review).toHaveFocus();
  await expect.element(review).toHaveAttribute("aria-expanded", "false");
  await userEvent.keyboard("{Enter}");
  await expect.element(button("Show exact identifiers")).toBeVisible();
  const rectangle = button("Send agent request").element().getBoundingClientRect();
  expect(rectangle.height).toBeGreaterThanOrEqual(44);
  expect(commandSwarmNode).not.toHaveBeenCalled();
  await button("Send agent request").click();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ action: "dispatch",
    swarmId: "workflow", runId: "run", nodeId: "agent-node", attemptId: "attempt", expectedRunRevision: 1, expectedPolicyRevision: 2 }));
  await expect.element(page.getByText("Sending the request to the destination host.")).toBeVisible();
});

it("enables an eligible offer but requires destination review and explicit local dispatch", async () => {
  const owner = fixture({ ...snapshot(localNode), canOfferPairedAgent: true }, { serverId: "destination", pairedSwarmAgents: 1 });
  const { rerender } = render(panel(owner.client));
  await button("Allow paired agent requests").click();
  expect(owner.updateSwarmPolicy).not.toHaveBeenCalled();
  await button("Save policy").click();
  expect(owner.updateSwarmPolicy).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ policy: expect.objectContaining({
    allowPairedAgentRequests: true, hostAllowlist: ["existing-host", "destination"], providerAllowlist: ["mock"],
  }) }));
  const incoming = { ...snapshot(localNode), runId: run.id, runs: [run], attempts: [attempt],
    policy: { ...snapshot(localNode).policy, allowPairedAgentRequests: true, providerAllowlist: ["mock"], hostAllowlist: ["destination"] } };
  const request = { deviceId: "paired-device", sourceHostId: "requester" };
  const denied = fixture({ ...incoming, incomingPairedAgent: { ...request, canDispatch: false } }, { serverId: "destination" });
  rerender(panel(denied.client));
  await expect.element(page.getByText(/Local dispatch is unavailable/)).toBeVisible();
  await expect.element(button("Review local dispatch for Review release")).not.toBeInTheDocument();
  await expect.element(button("Dispatch Review release")).not.toBeInTheDocument();
  const permitted = fixture({ ...incoming, incomingPairedAgent: { ...request, canDispatch: true } }, { serverId: "destination" });
  rerender(panel(permitted.client));
  await button("Review local dispatch for Review release").click();
  await expect.element(page.getByText(localPrompt, { exact: true })).toBeVisible();
  await expect.element(page.getByText("Paired device: paired-device")).toBeVisible();
  await button("Show exact identifiers").click();
  await expect.element(page.getByText("Paired device ID: paired-device")).toBeVisible();
  await expect.element(page.getByText("Source-supplied host label: requester")).toBeVisible();
  expect(permitted.commandSwarmNode).not.toHaveBeenCalled();
  await button("Confirm local dispatch").click();
  expect(permitted.commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ action: "dispatch", attemptId: "attempt" }));
  const paired = fixture({ ...snapshot(localNode), canOfferPairedAgent: true }, { serverId: "destination", pairedSwarm: 1, pairedSwarmAgents: 1 });
  rerender(panel(paired.client));
  await expect.element(page.getByText(/Paired device: inspect runs/)).toBeVisible();
  await expect.element(button("Add paired agent node")).not.toBeInTheDocument();
  await expect.element(button("Allow paired agent requests")).not.toBeInTheDocument();
});
