import { expect, test } from "vitest";
import { SessionInboundMessageSchema, parseServerInfoStatusPayload } from "./messages.js";
import { HubSwarmMeasurementTransferSchema, SwarmNodeSchema } from "./swarm.js";
import { validateWSOutboundMessage } from "./validation/ws-outbound.js";

const pin = {
  hubOrigin: "https://hub.example.test", runId: "00000000-0000-4000-8000-000000000001",
  workspaceId: "workspace", workerId: "00000000-0000-4000-8000-000000000002",
  scheduleId: "sch_" + "a".repeat(32), trigger: "measure", revision: 2, expiresMs: 1_800_000_000_000,
};
const node = {
  id: "step", title: "Hub Measurement", topology: "hub", kind: "experiment", riskClass: "r2",
  hostId: "srv_" + "b".repeat(32), experimentId: "exp_1", maxAttempts: 1, dependsOn: [], requiredArtifacts: [],
  hubMeasurement: pin,
};
const definition = {
  id: "workflow", workspaceId: "workspace", ownerId: "owner", title: "Workflow", evaluatorRequired: true,
  createdAt: "now", updatedAt: "now", autoApproveThrough: 1, nodes: [node],
  budget: { wallClockSeconds: 60, providerBudgetCents: 0, maxParallel: 1, maxChildren: 3, maxDepth: 1 },
};
const read = (type: string, payload: unknown) => validateWSOutboundMessage({
  type: "session", message: { type, payload },
});

test("preserves the approved target in create requests, saved definitions, and current host capability", () => {
  expect(SessionInboundMessageSchema.parse({type: "workspace.swarm.create.request", requestId: "q", definition}))
    .toMatchObject({definition});
  expect(read("workspace.swarm.list.response", { requestId: "q", workspaceId: "workspace", swarms: [definition] }))
    .toMatchObject({success: true, data: {message: {payload: {swarms: [definition]}}}});
  expect(read("workspace.swarm.create.response", { requestId: "q", swarm: definition }))
    .toMatchObject({success: true, data: {message: {payload: {swarm: definition}}}});
  const rustDefinition = { ...definition, nodes: [{ ...node, reservedCents: 0 }] };
  expect(read("workspace.swarm.create.response", { requestId: "q", swarm: rustDefinition }))
    .toMatchObject({success: true, data: {message: {payload: {swarm: rustDefinition}}}});
  const capability = { status: "server_info", serverId: "srv_" + "b".repeat(32), swarmHubMeasurements: 1 };
  expect(read("status", capability)).toMatchObject({ success: true, data: { message: { payload: capability } } });
  expect(parseServerInfoStatusPayload(capability)?.swarmHubMeasurements).toBe(1);
  const futureNode = { ...node, hubMeasurement: { ...pin, futureLabel: "optional" } };
  expect(read("workspace.swarm.create.response", { requestId: "q", swarm: {...definition, nodes: [futureNode]} }))
    .toMatchObject({ success: true, data: { message: { payload: { swarm: definition } } } });
});

test("rejects partial, mixed, edited, or malformed Hub nodes without falling back to a local step", () => {
  for (const malformed of [
    { hubMeasurement: undefined }, { topology: "local" }, { topology: "unexpected" }, { maxAttempts: 2 }, { riskClass: "r1" },
    { provider: "mock" }, { reservedCents: 1 }, { prompt: "fall back" }, { experimentId: undefined },
    { hubMeasurement: { ...pin, revision: 0 } }, { hubMeasurement: { ...pin, expiresMs: 8.8 } },
  ]) {
    const untrusted = { ...node, ...malformed };
    expect(SwarmNodeSchema.safeParse(untrusted).success).toBe(false);
    expect(read("workspace.swarm.create.response", { requestId: "q", swarm: {...definition, nodes: [untrusted]} }).success).toBe(false);
  }
  expect(read("workspace.swarm.create.response", { requestId: "q", swarm: {...definition, workspaceId: "other"} }).success).toBe(false);
  expect(read("workspace.swarm.create.response", { requestId: "q", swarm: {...definition, nodes: [node, {...node, id: "two"}]} }).success).toBe(false);
  const transfer = { ...pin, hostId: node.hostId, experimentId: node.experimentId };
  expect(HubSwarmMeasurementTransferSchema.safeParse(transfer).success).toBe(true);
  for (const invalid of [
    { ...transfer, extra: true }, { ...transfer, hubOrigin: "https://hub.example.test/" },
    { ...transfer, hubOrigin: "http://hub.example.test" }, { ...transfer, hubOrigin: "https://me@hub.example.test" },
  ]) expect(HubSwarmMeasurementTransferSchema.safeParse(invalid).success).toBe(false);
});

test("requires both pins to name the same remote workspace and preserves the exact paired review", () => {
  const targetPin = { ...pin, workspaceId: "destination" };
  const pairedMeasurement = { workspaceId: "destination", registrationId: "registration", binding: "a".repeat(64) };
  const paired = { ...node, hubMeasurement: targetPin, pairedMeasurement };
  const workflow = { ...definition, nodes: [paired] };
  expect(SessionInboundMessageSchema.parse({ type: "workspace.swarm.create.request", requestId: "q", definition: workflow }))
    .toMatchObject({ definition: workflow });
  for (const invalid of [{ ...paired, pairedMeasurement: undefined }, { ...paired, hubMeasurement: pin },
    { ...paired, topology: "pairedHosts" }]) {
    expect(read("workspace.swarm.create.response", { requestId: "q", swarm: { ...workflow, nodes: [invalid] } }).success).toBe(false);
  }
  const request = { requestId: "q", workspaceId: definition.workspaceId, hostId: node.hostId, experimentId: node.experimentId,
    hubMeasurement: targetPin };
  expect(SessionInboundMessageSchema.parse({ type: "workspace.swarm.hub-target.request", ...request })).toMatchObject(request);
  const receipt = { ...request, registrationId: pairedMeasurement.registrationId, binding: pairedMeasurement.binding,
    baselineCommit: "b".repeat(40), title: "Reviewed baseline" };
  expect(read("workspace.swarm.hub-target.response", receipt)).toMatchObject({ success: true, data: { message: { payload: receipt } } });
  expect(read("workspace.swarm.hub-target.response", { ...receipt, baselineCommit: "branch" }).success).toBe(false);
  expect(parseServerInfoStatusPayload({ status: "server_info", serverId: node.hostId, pairedHubMeasurements: 1 })
    ?.pairedHubMeasurements).toBe(1);
});
