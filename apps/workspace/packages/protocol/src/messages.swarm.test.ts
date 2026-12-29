import { describe, expect, it } from "vitest";
import { SessionInboundMessageSchema, SessionOutboundMessageSchema } from "./messages.js";

describe("swarm wire contracts", () => {
  it("validates a visual DAG definition", () => {
    const definition = {
      id: "swarm-1", workspaceId: "workspace-1", ownerId: "owner", title: "Ship feature",
      nodes: [{ id: "analyze", title: "Analyze", kind: "analysis", dependsOn: [], riskClass: "r0", maxAttempts: 3, requiredArtifacts: [] }],
      budget: { wallClockSeconds: 7200, providerBudgetCents: 5000, maxParallel: 16, maxChildren: 64, maxDepth: 16 },
      autoApproveThrough: 2, evaluatorRequired: true, createdAt: "now", updatedAt: "now",
    } as const;
    const request = { type: "workspace.swarm.create.request" as const, requestId: "req-1", definition };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    const response = { type: "workspace.swarm.create.response" as const, payload: { requestId: "req-1", swarm: definition } };
    expect(SessionOutboundMessageSchema.parse(response)).toEqual(response);
  });
});
