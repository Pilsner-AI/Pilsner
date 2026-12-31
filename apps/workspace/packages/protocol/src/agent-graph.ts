import { z } from "zod";

export const AgentGraphMessageSchema = z.object({ id: z.string().min(1), workspaceId: z.string().min(1), runId: z.string().nullable().optional(), senderId: z.string().min(1), recipientId: z.string().min(1), body: z.string().min(1).max(16384), idempotencyKey: z.string().min(1).max(256), createdAt: z.string(), deliveredAt: z.string().nullable().optional() });
export type AgentGraphMessage = z.infer<typeof AgentGraphMessageSchema>;
export const WorkspaceAgentGraphMessagesListRequestSchema = z.object({ type: z.literal("workspace.agent_graph.messages.list.request"), requestId: z.string(), workspaceId: z.string().min(1), runId: z.string().optional(), limit: z.number().int().positive().max(500).optional() });
export const WorkspaceAgentGraphMessagesListResponseSchema = z.object({ type: z.literal("workspace.agent_graph.messages.list.response"), payload: z.object({ requestId: z.string(), workspaceId: z.string(), messages: z.array(AgentGraphMessageSchema) }) });
export const WorkspaceAgentGraphMessageSendRequestSchema = z.object({ type: z.literal("workspace.agent_graph.message.send.request"), requestId: z.string(), message: AgentGraphMessageSchema });
export const WorkspaceAgentGraphMessageSendResponseSchema = z.object({ type: z.literal("workspace.agent_graph.message.send.response"), payload: z.object({ requestId: z.string(), message: AgentGraphMessageSchema, accepted: z.boolean() }) });
export const WorkspaceAgentGraphSubscribeRequestSchema = z.object({ type: z.literal("workspace.agent_graph.subscribe.request"), requestId: z.string(), workspaceId: z.string().min(1), runId: z.string().optional(), after: z.string().optional(), limit: z.number().int().positive().max(500).optional() });
export const WorkspaceAgentGraphSubscribeResponseSchema = z.object({ type: z.literal("workspace.agent_graph.subscribe.response"), payload: z.object({ requestId: z.string(), subscriptionId: z.string().min(1), workspaceId: z.string(), cursor: z.string(), messages: z.array(AgentGraphMessageSchema) }) });
export const WorkspaceAgentGraphUpdateSchema = z.object({ type: z.literal("workspace.agent_graph.update"), payload: z.object({ subscriptionId: z.string().min(1), workspaceId: z.string(), cursor: z.string(), message: AgentGraphMessageSchema }) });

export const WorkspaceAgentGraphClosedSchema = z.object({
  type: z.literal("workspace.agent_graph.closed"),
  payload: z.object({
    subscriptionId: z.string().min(1),
    workspaceId: z.string().min(1),
    code: z.enum(["access_denied", "unavailable"]),
  }),
});
