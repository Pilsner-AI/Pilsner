import { z } from "zod";

export const SwarmNodeKindSchema = z.enum(["analysis", "coding", "testing", "review", "git", "terminal", "browser", "provider", "evaluation", "approval", "artifact"]);
export const SwarmRiskClassSchema = z.enum(["r0", "r1", "r2", "r3"]);
export const SwarmBudgetSchema = z.object({
  wallClockSeconds: z.number().int().positive().max(86_400),
  providerBudgetCents: z.number().int().nonnegative().max(10_000_000),
  maxParallel: z.number().int().positive().max(256),
  maxChildren: z.number().int().positive().max(1_024),
  maxDepth: z.number().int().positive().max(128),
});
export const SwarmNodeSchema = z.object({
  id: z.string().min(1),
  title: z.string().min(1).max(256),
  kind: SwarmNodeKindSchema,
  dependsOn: z.array(z.string()),
  riskClass: SwarmRiskClassSchema,
  maxAttempts: z.number().int().min(1).max(3),
  agentId: z.string().optional(),
  hostId: z.string().optional(),
  requiredArtifacts: z.array(z.string()),
});
export const SwarmDefinitionSchema = z.object({
  id: z.string().min(1),
  workspaceId: z.string().min(1),
  ownerId: z.string().min(1),
  title: z.string().min(1).max(256),
  nodes: z.array(SwarmNodeSchema),
  budget: SwarmBudgetSchema,
  autoApproveThrough: z.number().int().min(0).max(3),
  evaluatorRequired: z.boolean(),
  createdAt: z.string(),
  updatedAt: z.string(),
});
export const SwarmRunSchema = z.object({
  id: z.string().min(1),
  swarmId: z.string().min(1),
  status: z.enum(["draft", "queued", "running", "paused", "failed", "completed", "canceled"]),
  revision: z.number().int().positive(),
  startedAt: z.string().nullable().optional(),
  finishedAt: z.string().nullable().optional(),
  spentSeconds: z.number().int().nonnegative(),
  spentCents: z.number().int().nonnegative(),
  activeChildren: z.number().int().nonnegative(),
  createdAt: z.string(),
});
export type SwarmDefinition = z.infer<typeof SwarmDefinitionSchema>;
export type SwarmNode = z.infer<typeof SwarmNodeSchema>;
export type SwarmRun = z.infer<typeof SwarmRunSchema>;

export const WorkspaceSwarmListRequestSchema = z.object({ type: z.literal("workspace.swarm.list.request"), requestId: z.string(), workspaceId: z.string().min(1) });
export const WorkspaceSwarmListResponseSchema = z.object({ type: z.literal("workspace.swarm.list.response"), payload: z.object({ requestId: z.string(), workspaceId: z.string(), swarms: z.array(SwarmDefinitionSchema) }) });
export const WorkspaceSwarmCreateRequestSchema = z.object({ type: z.literal("workspace.swarm.create.request"), requestId: z.string(), definition: SwarmDefinitionSchema });
export const WorkspaceSwarmCreateResponseSchema = z.object({ type: z.literal("workspace.swarm.create.response"), payload: z.object({ requestId: z.string(), swarm: SwarmDefinitionSchema }) });
export const WorkspaceSwarmControlRequestSchema = z.object({ type: z.literal("workspace.swarm.control.request"), requestId: z.string(), swarmId: z.string().min(1), action: z.enum(["run", "pause", "resume", "cancel"]) });
export const WorkspaceSwarmControlResponseSchema = z.object({ type: z.literal("workspace.swarm.control.response"), payload: z.object({ requestId: z.string(), swarmId: z.string(), accepted: z.boolean(), status: SwarmRunSchema.shape.status }) });
