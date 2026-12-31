import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { DaemonClient } from "@getpaseo/client";
import type { SwarmHubTargetRequest, SwarmDefinition, SwarmInspect, SwarmNodeCommand, SwarmPolicyUpdateInput } from "@getpaseo/protocol/swarm";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { HubMeasurementPicker, type PairedHubSource } from "./swarm-hub-measurement";
import { SwarmPanel } from "./swarm-panel";
import { ResearchPlacementOffer } from "./experiments-panel";

vi.mock("./swarm-graph-feed", () => ({ startSwarmGraphFeed: () => ({ stop() {} }) }));
beforeEach(() => vi.stubGlobal("React", React));
afterEach(cleanup);

const button = (name: string) => page.getByRole("button", {name, exact: true});
const transferFor = () => ({
  hubOrigin: "https://hub.example.test", runId: "00000000-0000-4000-8000-000000000001", workspaceId: "workspace",
  workerId: "00000000-0000-4000-8000-000000000002", scheduleId: "sch_" + "a".repeat(32), trigger: "measure", revision: 2,
  expiresMs: Date.now() + 60_000, experimentId: "exp_1", hostId: "srv_" + "b".repeat(32),
});
const encode = (raw: object) => "pilsner-swarm-research-v1:" + JSON.stringify(raw);

it.each([390, 1440])("shows the exact uncertain Hub run and revokes without launching at %i px", async width => {
  await page.viewport(width, 920);
  const transfer = transferFor();
  const list = vi.fn(async () => [{ binding: "a".repeat(64), sourceHostId: "source", deviceId: "paired-device",
    expiresMs: transfer.expiresMs, admitted: false, uncertain: true, hubRunId: transfer.runId }]);
  const launch = vi.fn();
  const revoke = vi.fn(async () => { list.mockResolvedValue([]); });
  const client = { listOwnedResearchOffers: list, manageResearchOffer: revoke, controlExperiment: launch } as unknown as DaemonClient;
  render(<ResearchPlacementOffer client={client} disabled={false}
    definition={{ id: transfer.experimentId, workspaceId: transfer.workspaceId }}
    hubHost={{ id: transfer.hostId, label: "Destination" }} />);
  await button("Manage paired Hub offers").click();
  await expect.element(page.getByText("Hub run: " + transfer.runId)).toBeVisible();
  await expect.element(page.getByText(/Do not send this transfer again/)).toBeVisible();
  await button("Revoke offer 1 for source").click();
  await expect.element(page.getByText("No current offers for this experiment.")).toBeVisible();
  expect(list).toHaveBeenLastCalledWith(transfer.workspaceId, transfer.experimentId, true);
  expect(revoke).toHaveBeenCalledExactlyOnceWith({ action: "revoke", binding: "a".repeat(64),
    workspaceId: transfer.workspaceId, experimentId: transfer.experimentId }, true);
  expect(launch).not.toHaveBeenCalled();
});

it.each([390, 1440])("reviews, saves, allows, and explicitly dispatches one exact Hub target at %i px", async width => {
  await page.viewport(width, 920);
  const { experimentId, hostId, ...pin } = transferFor();
  let detail: SwarmInspect | undefined;
  const createSwarm = vi.fn(async (swarm: SwarmDefinition) => {
    detail = { requestId: "q", swarm, canManagePolicy: true, policyRevision: 1, runId: null,
      policy: { providerAllowlist: [], hostAllowlist: ["previous"], networkAllowed: false, externalDestinations: [], requireTwoPersonR3: false },
      runs: [], approvals: [], attempts: [], artifacts: [], evaluations: [] };
    return { swarm };
  });
  const updateSwarmPolicy = vi.fn(async (input: SwarmPolicyUpdateInput) => {
    detail = {...detail!, policy: input.policy, policyRevision: 2};
    return { policy: detail.policy, swarmId: detail.swarm.id, policyRevision: 2 };
  });
  const controlSwarm = vi.fn(async () => {
    const [node] = detail!.swarm.nodes.filter(item => item.hubMeasurement);
    detail = { ...detail!, runId: "swarm-run", dispatchableAttemptIds: ["attempt"], runs: [{
      id: "swarm-run", swarmId: detail!.swarm.id, status: "running", revision: 1, spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now",
    }], attempts: [{ id: "attempt", runId: "swarm-run", nodeId: node.id, status: "queued", attempt: 1 }] };
    return { accepted: true };
  });
  const commandSwarmNode = vi.fn(async (input: SwarmNodeCommand) => {
    detail = {...detail!, runs: [{ ...detail!.runs[0], revision: 2 }], dispatchableAttemptIds: [],
      attempts: [{ ...detail!.attempts[0], status: "running" }]};
    return { ...input, revision: 2, policyRevision: 2, accepted: true };
  });
  const client = {
    getLastServerInfoMessage: () => ({ serverId: hostId, hostname: "Fixture host", swarmHubMeasurements: 1 }),
    listSwarms: async () => ({ swarms: detail ? [detail.swarm] : [] }), inspectSwarm: async () => detail,
    fetchAgents: async () => ({ entries: [] }), createSwarm, controlSwarm, updateSwarmPolicy, commandSwarmNode,
  } as unknown as DaemonClient;
  render(<SwarmPanel client={client} workspaceId={pin.workspaceId} connected visible onClose={() => {}} />);
  const input = page.getByLabelText("Hub Research transfer");
  await input.fill(encode({ ...pin, experimentId, hostId: "srv_" + "c".repeat(32) }));
  await button("Review transfer").click();
  await expect.element(page.getByText("This transfer names a different host.")).toBeVisible();
  await input.fill(encode({ ...pin, experimentId, hostId, expiresMs: Date.now() - 10_000 }));
  await button("Review transfer").click();
  await expect.element(page.getByText(/This transfer expired/)).toBeVisible();
  const exact = encode({ ...pin, experimentId, hostId });
  await input.fill(exact.replace('{"hubOrigin"', '{"hostId":"wrong","hubOrigin"'));
  await button("Review transfer").click();
  await expect.element(page.getByText(/not a complete Hub Research transfer/)).toBeVisible();
  await input.fill(exact);
  button("Review transfer").element().focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByRole("heading", { name: "Review Hub measurement", exact: true })).toHaveFocus();
  await expect.element(page.getByText(pin.workerId, {exact: true})).toBeVisible();
  expect(createSwarm).not.toHaveBeenCalled();
  await button("Add reviewed measurement").click();
  await button("Create visual DAG").click();
  const saved = createSwarm.mock.calls[0][0].nodes.find(node => node.hubMeasurement);
  expect(saved).toMatchObject({ kind: "experiment", topology: "hub", hostId, experimentId, riskClass: "r2", maxAttempts: 1, hubMeasurement: pin });
  expect(saved).not.toHaveProperty("reservedCents");
  await expect.element(button("Run")).toBeDisabled();
  await button("Allow Hub measurement host").click();
  await expect.element(button("Run")).toBeDisabled();
  await button("Save policy").click();
  await button("Run").click();
  expect(updateSwarmPolicy.mock.calls[0][0].policy.hostAllowlist).toEqual(["previous", hostId]);
  const dispatch = button("Review Hub dispatch for Hub measurement: measure");
  await expect.element(dispatch).toBeEnabled();
  dispatch.element().focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByRole("heading", { name: "Dispatch this Hub Research measurement?", exact: true })).toHaveFocus();
  expect(commandSwarmNode).not.toHaveBeenCalled();
  await button("Confirm Hub dispatch").click();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    action: "dispatch", attemptId: "attempt", nodeId: saved?.id, runId: "swarm-run", expectedRunRevision: 1, expectedPolicyRevision: 2,
  }));
  await expect.element(page.getByText(/Waiting for Research\. Keep in Research/)).toBeVisible();
  await expect.element(button("Retry Hub measurement: measure")).not.toBeInTheDocument();
  await expect.element(button("Reassign Hub measurement: measure")).not.toBeInTheDocument();
  await button("Copy New development swarm to the editor").click();
  await expect.element(button("Save as new swarm")).toBeDisabled();
  const next = { ...pin, experimentId, hostId, runId: "00000000-0000-4000-8000-000000000003", trigger: "again" };
  await page.getByLabelText("Hub Research transfer").fill(encode(next));
  await button("Review transfer").click();
  await button("Replace reviewed measurement").click();
  await button("Save as new swarm").click();
  expect(createSwarm).toHaveBeenCalledTimes(2);
  const copy = createSwarm.mock.calls[1][0];
  expect(copy.nodes.find(node => node.hubMeasurement)).toMatchObject({
    id: saved!.id, maxAttempts: 1, riskClass: saved!.riskClass,
    hubMeasurement: { runId: next.runId, trigger: next.trigger },
  });
  expect(copy.nodes.map(node => node.dependsOn)).toEqual(createSwarm.mock.calls[0][0].nodes.map(node => node.dependsOn));
  expect(commandSwarmNode).toHaveBeenCalledTimes(1);
});

const pairedFixture = () => {
  const transfer = { ...transferFor(), workspaceId: "destination-workspace" };
  const sourceId = "srv_" + "c".repeat(32);
  const info = { serverId: sourceId, hostname: "Source host", swarmHubMeasurements: 1, pairedHubMeasurements: 1 };
  const state = { status: "connected" };
  const target = { registrationId: "registration-b", binding: "c".repeat(64), baselineCommit: "d".repeat(40), title: "Destination baseline" };
  const client = {
    getLastServerInfoMessage: () => info,
    getConnectionState: () => state,
    subscribeConnectionStatus: () => () => {},
    listHosts: async () => ({ self: { serverId: sourceId }, hosts: [
      { registrationId: target.registrationId, serverId: transfer.hostId, enabled: true, status: "offline", label: "Target host" },
    ] }),
    resolveSwarmHubTarget: vi.fn(async (request: SwarmHubTargetRequest) => ({ ...request, ...target })),
  };
  return { transfer, sourceId, target, client };
};

it("reviews a paired destination and exact baseline before saving both pins and allowing both hosts", async () => {
  const { transfer, sourceId, target, client: sourceClient } = pairedFixture();
  let detail: SwarmInspect;
  const createSwarm = vi.fn(async (swarm: SwarmDefinition) => {
    detail = { requestId: "q", swarm, canManagePolicy: true, policyRevision: 1, runId: null,
      policy: { providerAllowlist: [], hostAllowlist: [], networkAllowed: false, externalDestinations: [], requireTwoPersonR3: false },
      runs: [], approvals: [], attempts: [], artifacts: [], evaluations: [] };
    return { swarm };
  });
  const updateSwarmPolicy = vi.fn(async (input: SwarmPolicyUpdateInput) => {
    detail = { ...detail, policy: input.policy, policyRevision: 2 };
    return { policy: detail.policy, swarmId: detail.swarm.id, policyRevision: 2 };
  });
  const controlSwarm = vi.fn(async () => {
    const node = detail.swarm.nodes.find(item => item.hubMeasurement)!;
    detail = { ...detail, runId: "run", dispatchableAttemptIds: ["attempt"], runs: [{
      id: "run", swarmId: detail.swarm.id, status: "running", revision: 1,
      spentSeconds: 0, spentCents: 0, activeChildren: 0, createdAt: "now",
    }], attempts: [{ id: "attempt", runId: "run", nodeId: node.id, status: "queued", attempt: 1 }] };
    return { accepted: true };
  });
  const commandSwarmNode = vi.fn(async (input: SwarmNodeCommand) => {
    detail = { ...detail, runs: [{ ...detail.runs[0], revision: 2 }], dispatchableAttemptIds: [],
      pairedMeasurementStates: [{ attemptId: "attempt", stage: "review" }], attempts: [{ ...detail.attempts[0], status: "running" }] };
    return { ...input, revision: 2, policyRevision: 2, accepted: true };
  });
  const client = { ...sourceClient, listSwarms: async () => ({ swarms: [] }), inspectSwarm: async () => detail,
    fetchAgents: async () => ({ entries: [] }), createSwarm, updateSwarmPolicy, controlSwarm, commandSwarmNode } as unknown as DaemonClient;
  render(<SwarmPanel client={client} workspaceId="source-workspace" connected visible onClose={() => {}} />);
  await page.getByLabelText("Hub Research transfer").fill(encode(transfer));
  await button("Review transfer").click();
  await expect.element(page.getByText("Frozen baseline: " + target.baselineCommit)).toBeVisible();
  await expect.element(page.getByText("Target host (" + transfer.hostId + ")")).toBeVisible();
  expect(createSwarm).not.toHaveBeenCalled();
  await button("Add reviewed measurement").click();
  await expect.element(page.getByText(/Added the pinned Hub Research measurement/)).toBeVisible();
  await button("Create visual DAG").click();
  const saved = createSwarm.mock.calls[0][0].nodes.find(node => node.hubMeasurement);
  expect(saved).toMatchObject({ topology: "hub", hostId: transfer.hostId, experimentId: transfer.experimentId,
    hubMeasurement: { workspaceId: transfer.workspaceId, runId: transfer.runId },
    pairedMeasurement: { workspaceId: transfer.workspaceId, registrationId: target.registrationId, binding: target.binding },
  });
  await expect.element(button("Run")).toBeDisabled();
  await button("Allow Hub measurement hosts").click();
  await expect.element(button("Run")).toBeDisabled();
  await button("Save policy").click();
  expect(updateSwarmPolicy.mock.calls[0][0].policy.hostAllowlist).toEqual([sourceId, transfer.hostId]);
  await button("Run").click();
  await expect.element(button("Review Hub dispatch for Hub measurement: measure")).not.toBeInTheDocument();
  await button("Run paired measurement Hub measurement: measure").click();
  expect(commandSwarmNode).not.toHaveBeenCalled();
  await button("Confirm measurement on selected host").click();
  expect(commandSwarmNode).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ action: "dispatch", nodeId: saved?.id }));
  await expect.element(page.getByText(/Ready for review. Open Research on Target host/)).toBeVisible();
});

it("refuses a mismatched paired receipt and drops a pending review when the selection changes", async () => {
  const { transfer, sourceId, target, client } = pairedFixture();
  let release!: () => void;
  client.resolveSwarmHubTarget
    .mockImplementationOnce(async request => ({ ...request, ...target, experimentId: "other" }))
    .mockImplementationOnce(async request => {
      await new Promise<void>(resolve => { release = resolve; });
      return { ...request, ...target };
    });
  const onAdd = vi.fn();
  const picker = (selectionKey: string) => <HubMeasurementPicker workspaceId="source-workspace" host={{ id: sourceId, label: "Source" }}
    pairedSource={client as unknown as PairedHubSource} selectionKey={selectionKey} disabled={false} replacing={false} onAdd={onAdd} />;
  const { rerender } = render(picker("one"));
  await page.getByLabelText("Hub Research transfer").fill(encode(transfer));
  await button("Review transfer").click();
  await expect.element(page.getByRole("alert").filter({ hasText: "Could not verify the paired destination." })).toBeVisible();
  await expect.element(button("Add reviewed measurement")).not.toBeInTheDocument();
  await button("Review transfer").click();
  await expect.poll(() => client.resolveSwarmHubTarget.mock.calls.length).toBe(2);
  rerender(picker("two"));
  release();
  await expect.element(button("Review transfer")).toBeEnabled();
  await expect.element(button("Add reviewed measurement")).not.toBeInTheDocument();
  expect(onAdd).not.toHaveBeenCalled();
});
