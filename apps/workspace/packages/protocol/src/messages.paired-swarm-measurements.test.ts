import { expect, test } from "vitest";
import { SessionInboundMessageSchema } from "./messages.js";
import { validateWSOutboundMessage } from "./validation/ws-outbound.js";

const request = { type: "workspace.swarm.measurements.request", requestId: "r1", workspaceId: "workspace", serverId: "destination" } as const;
const binding = "e".repeat(64);
const item = { workspaceId: "workspace", experimentId: "exp", title: "Rust measurement", baselineCommit: "d".repeat(40), binding };
const pin = { workspaceId: "workspace", registrationId: "registration", binding };
const outbound = (type: string, payload: unknown) => validateWSOutboundMessage({ type: "session", message: { type, payload } });

test("validates the bounded discovery request, items and version flag", () => {
  expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
  expect(SessionInboundMessageSchema.safeParse({ ...request, serverId: "" }).success).toBe(false);
  const payload = { requestId: request.requestId, workspaceId: request.workspaceId, serverId: request.serverId, registrationId: pin.registrationId, items: [item] };
  expect(outbound("workspace.swarm.measurements.response", payload)).toMatchObject({ success: true, data: { message: { payload } } });
  expect(outbound("workspace.swarm.measurements.response", { ...payload, items: Array(65).fill(item) }).success).toBe(false);
  expect(outbound("workspace.swarm.measurements.response", { ...payload, items: [{ ...item, binding: "E".repeat(64) }] }).success).toBe(false);
  expect(outbound("status", { status: "server_info", serverId: "source", pairedSwarmMeasurements: 1 })).toMatchObject({
    success: true, data: { message: { payload: { pairedSwarmMeasurements: 1 } } },
  });
});

test("retains a paired measurement pin in a swarm definition roundtrip", () => {
  const node = { id: "node", title: item.title, kind: "experiment", topology: "pairedHosts", riskClass: "r2", experimentId: item.experimentId,
    hostId: request.serverId, pairedMeasurement: pin, maxAttempts: 1, reservedCents: 0, dependsOn: [], requiredArtifacts: [] };
  const swarm = { id: "swarm", title: "Workflow", workspaceId: request.workspaceId, ownerId: "local-owner", createdAt: "now", updatedAt: "now",
    autoApproveThrough: 1, evaluatorRequired: false, nodes: [node], budget: {
      wallClockSeconds: 100, providerBudgetCents: 0, maxParallel: 1, maxChildren: 1, maxDepth: 1,
    } };
  expect(SessionInboundMessageSchema.parse({ type: "workspace.swarm.create.request", requestId: "r1", definition: swarm }))
    .toMatchObject({ definition: { nodes: [node] } });
  expect(outbound("workspace.swarm.create.response", { requestId: "r1", swarm }))
    .toMatchObject({ success: true, data: { message: { payload: { swarm: { nodes: [node] } } } } });
});
