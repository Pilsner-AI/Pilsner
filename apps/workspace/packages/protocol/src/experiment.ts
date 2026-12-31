import { z } from "zod";

export const ExperimentMetricDirectionSchema = z.enum(["lowerIsBetter", "higherIsBetter"]);
export const ExperimentHostTargetSchema = z.enum(["local", "ssh", "vpn", "paired", "hub", "remote"]);
export const ExperimentRunStatusSchema = z.enum(["draft", "preparing", "running", "evaluating", "kept", "discarded", "crashed", "paused", "canceled"]);
export const ExperimentDecisionSchema = z.enum(["keep", "discard", "crash"]);
export const ExperimentSweepSchema = z.object({
  path: z.string().min(1).max(512), find: z.string().min(1).max(256),
  replacements: z.array(z.string().min(1).max(256)).min(1).max(12),
});
export const ExperimentSweepResultSchema = z.object({
  sourceCommit: z.string().regex(/^[a-f0-9]{40}(?:[a-f0-9]{24})?$/),
  trials: z.array(z.object({
    value: z.string().min(1).max(64), digest: z.string().regex(/^[a-f0-9]{64}$/),
  })).min(2).max(13),
  selected: z.number().int().min(0).max(12),
});
export type ExperimentSweep = z.infer<typeof ExperimentSweepSchema>;
export type ExperimentSweepResult = z.infer<typeof ExperimentSweepResultSchema>;

export const ExperimentBudgetSchema = z.object({
  wallClockSeconds: z.number().int().positive().max(604800), providerBudgetCents: z.number().int().nonnegative().max(100000000),
  computeSeconds: z.number().int().nonnegative().max(604800), maxAttempts: z.number().int().positive().max(1024), maxArtifactBytes: z.number().int().positive().max(1073741824),
});
export const ExperimentEvaluatorSchema = z.object({ command: z.string().min(1).max(8192), metricName: z.string().min(1).max(256), direction: ExperimentMetricDirectionSchema, targetValue: z.string().nullable().optional(), tolerance: z.string().nullable().optional(), version: z.string().min(1).max(256), protectedPaths: z.array(z.string().min(1)) });
export const ExperimentDefinitionSchema = z.object({
  sweep: ExperimentSweepSchema.optional(),
  id: z.string().min(1), workspaceId: z.string().min(1), ownerId: z.string().min(1), title: z.string().min(1).max(256), objective: z.string().min(1).max(8192), hypothesis: z.string().max(8192), baselineCommit: z.string().min(1), targetHostId: z.string().nullable().optional(), topology: ExperimentHostTargetSchema,
  allowedPaths: z.array(z.string().min(1)), allowedCommands: z.array(z.string().min(1)), providerAllowlist: z.array(z.string().min(1)), budget: ExperimentBudgetSchema, evaluator: ExperimentEvaluatorSchema, createdAt: z.string(), updatedAt: z.string(),
});
export const ExperimentRunSchema = z.object({ id: z.string(), experimentId: z.string(), status: ExperimentRunStatusSchema, revision: z.number().int().positive(), baselineCommit: z.string(), startedAt: z.string().nullable().optional(), finishedAt: z.string().nullable().optional(), spentSeconds: z.number().int().nonnegative(), spentCents: z.number().int().nonnegative(), attemptCount: z.number().int().nonnegative(), createdAt: z.string() });
export const ExperimentAttemptSchema = z.object({ sweepResult: ExperimentSweepResultSchema.optional(), id: z.string(), runId: z.string(), attempt: z.number().int().positive(), status: z.string(), candidateRevision: z.string().nullable().optional(), metricValue: z.string().nullable().optional(), decision: ExperimentDecisionSchema.nullable().optional(), failureReason: z.string().nullable().optional(), startedAt: z.string().nullable().optional(), finishedAt: z.string().nullable().optional() });
export const ExperimentMetricSchema = z.object({ id: z.string(), runId: z.string(), attemptId: z.string(), name: z.string(), value: z.string(), direction: ExperimentMetricDirectionSchema, evaluatorVersion: z.string(), createdAt: z.string() });
export const ExperimentArtifactSchema = z.object({ id: z.string(), runId: z.string(), attemptId: z.string().nullable().optional(), kind: z.string(), title: z.string(), digest: z.string(), provenance: z.string(), createdAt: z.string() });
export const ExperimentDecisionRecordSchema = z.object({ id: z.string(), runId: z.string(), decision: ExperimentDecisionSchema, reason: z.string(), actorId: z.string(), idempotencyKey: z.string(), createdAt: z.string() });
export type ExperimentDefinition = z.infer<typeof ExperimentDefinitionSchema>;
export type ExperimentRun = z.infer<typeof ExperimentRunSchema>;
export type ExperimentAttempt = z.infer<typeof ExperimentAttemptSchema>;
export type ExperimentMetric = z.infer<typeof ExperimentMetricSchema>;
export type ExperimentArtifact = z.infer<typeof ExperimentArtifactSchema>;
export type ExperimentDecision = z.infer<typeof ExperimentDecisionSchema>;
export type ExperimentDecisionRecord = z.infer<typeof ExperimentDecisionRecordSchema>;
export type ExperimentSnapshot = Omit<z.infer<typeof WorkspaceExperimentInspectResponseSchema>["payload"], "requestId">;

export const WorkspaceExperimentListRequestSchema = z.object({ type: z.literal("workspace.experiment.list.request"), requestId: z.string(), workspaceId: z.string().min(1) });
export const WorkspaceExperimentListResponseSchema = z.object({ type: z.literal("workspace.experiment.list.response"), payload: z.object({ requestId: z.string(), workspaceId: z.string(), experiments: z.array(ExperimentDefinitionSchema) }) });
export const WorkspaceExperimentCreateRequestSchema = z.object({ type: z.literal("workspace.experiment.create.request"), requestId: z.string(), definition: ExperimentDefinitionSchema });
export const WorkspaceExperimentCreateResponseSchema = z.object({ type: z.literal("workspace.experiment.create.response"), payload: z.object({ requestId: z.string(), experiment: ExperimentDefinitionSchema }) });
export const WorkspaceExperimentInspectRequestSchema = z.object({
  type: z.literal("workspace.experiment.inspect.request"), requestId: z.string(),
  experimentId: z.string().min(1), runId: z.string().min(1).max(256).optional(),
});
export const WorkspaceExperimentInspectResponseSchema = z.object({
  type: z.literal("workspace.experiment.inspect.response"),
  payload: z.object({
    requestId: z.string(), definition: ExperimentDefinitionSchema, runs: z.array(ExperimentRunSchema),
    attempts: z.array(ExperimentAttemptSchema), metrics: z.array(ExperimentMetricSchema),
    artifacts: z.array(ExperimentArtifactSchema),
    inspectedRunId: z.string().nullable().optional(), reviewReason: z.string().max(2000).nullable().optional(),
    metricHistory: z.array(ExperimentMetricSchema).max(24).optional(),
  }),
});
export const WorkspaceExperimentControlRequestSchema = z.object({
  type: z.literal("workspace.experiment.control.request"), requestId: z.string(), experimentId: z.string().min(1),
  action: z.enum(["launch", "pause", "resume", "cancel", "retry", "emergencyStop"]),
  targetHostId: z.string().optional(), runId: z.string().min(1).optional(),
  expectedRevision: z.number().int().positive().optional(),
});
export const WorkspaceExperimentControlResponseSchema = z.object({ type: z.literal("workspace.experiment.control.response"), payload: z.object({ requestId: z.string(), experimentId: z.string(), accepted: z.boolean(), run: ExperimentRunSchema }) });
export const WorkspaceExperimentDecisionRequestSchema = z.object({ type: z.literal("workspace.experiment.decision.request"), sweepDigest: z.string().regex(/^[a-f0-9]{64}$/).optional(), requestId: z.string(), runId: z.string().min(1), decision: ExperimentDecisionSchema, reason: z.string().min(1).max(2000), idempotencyKey: z.string().min(1) });
export const WorkspaceExperimentDecisionResponseSchema = z.object({ type: z.literal("workspace.experiment.decision.response"), payload: z.object({ requestId: z.string(), decision: ExperimentDecisionRecordSchema, applied: z.boolean() }) });
export const WorkspaceExperimentAddToSwarmRequestSchema = z.object({ type: z.literal("workspace.experiment.add_to_swarm.request"), requestId: z.string(), experimentId: z.string().min(1), swarmId: z.string().min(1), nodeId: z.string().min(1).optional() });
export const WorkspaceExperimentAddToSwarmResponseSchema = z.object({ type: z.literal("workspace.experiment.add_to_swarm.response"), payload: z.object({ requestId: z.string(), swarmId: z.string(), experimentId: z.string(), nodeId: z.string() }) });
export const WorkspaceExperimentMetricRecordRequestSchema = z.object({ type: z.literal("workspace.experiment.metric.record.request"), requestId: z.string(), metric: ExperimentMetricSchema });
export const WorkspaceExperimentMetricRecordResponseSchema = z.object({ type: z.literal("workspace.experiment.metric.record.response"), payload: z.object({ requestId: z.string(), metric: ExperimentMetricSchema }) });
export const WorkspaceExperimentArtifactRecordRequestSchema = z.object({ type: z.literal("workspace.experiment.artifact.record.request"), requestId: z.string(), artifact: ExperimentArtifactSchema });
export const WorkspaceExperimentArtifactRecordResponseSchema = z.object({ type: z.literal("workspace.experiment.artifact.record.response"), payload: z.object({ requestId: z.string(), artifact: ExperimentArtifactSchema }) });
