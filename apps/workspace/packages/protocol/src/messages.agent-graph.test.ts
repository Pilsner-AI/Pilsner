import { describe, expect, it } from "vitest";
import { WorkspaceAgentGraphMessageSendRequestSchema, WorkspaceAgentGraphSubscribeRequestSchema, WorkspaceAgentGraphSubscribeResponseSchema, WorkspaceAgentGraphUpdateSchema } from "./agent-graph.js";

describe("agent graph wire contracts", () => {
  it("requires an explicit sender and recipient", () => {
    expect(WorkspaceAgentGraphMessageSendRequestSchema.safeParse({ type: "workspace.agent_graph.message.send.request", requestId: "req-1", message: { id: "m-1", workspaceId: "wks-1", senderId: "agent-a", recipientId: "agent-b", body: "handoff", idempotencyKey: "key-1", createdAt: "now" } }).success).toBe(true);
  });

  it("keeps graph subscriptions cursor-addressable and versioned", () => {
    expect(WorkspaceAgentGraphSubscribeRequestSchema.safeParse({ type: "workspace.agent_graph.subscribe.request", requestId: "req-2", workspaceId: "wks-1", runId: "run-1", after: "2026-12-29T00:00:00Z|m-1", limit: 50 }).success).toBe(true);
    const message = { id: "m-2", workspaceId: "wks-1", runId: "run-1", senderId: "agent-a", recipientId: "agent-b", body: "next", idempotencyKey: "key-2", createdAt: "2026-12-29T00:01:00Z", deliveredAt: null };
    expect(WorkspaceAgentGraphSubscribeResponseSchema.safeParse({ type: "workspace.agent_graph.subscribe.response", payload: { requestId: "req-2", subscriptionId: "sub-1", workspaceId: "wks-1", cursor: "2026-12-29T00:01:00Z|m-2", messages: [message] } }).success).toBe(true);
    expect(WorkspaceAgentGraphUpdateSchema.safeParse({ type: "workspace.agent_graph.update", payload: { subscriptionId: "sub-1", workspaceId: "wks-1", cursor: "2026-12-29T00:01:00Z|m-2", message } }).success).toBe(true);
  });
});
