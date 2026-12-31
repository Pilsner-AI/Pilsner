import { z } from "zod";
import { AgentProviderSchema } from "../provider-manifest.js";

export const ScheduleStatusSchema = z.enum(["active", "paused", "completed"]);
export type ScheduleStatus = z.infer<typeof ScheduleStatusSchema>;

export const ScheduleCadenceSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("every"),
    everyMs: z.number().int().positive(),
  }),
  z.object({
    type: z.literal("cron"),
    expression: z.string().trim().min(1),
    timezone: z.string().trim().min(1).optional(),
  }),
]);
export type ScheduleCadence = z.infer<typeof ScheduleCadenceSchema>;

export const ExperimentScheduleTargetSchema = z.object({
  type: z.literal("experiment"),
  experimentId: z.string().min(1).max(256),
  workspaceId: z.string().min(1).max(256),
  targetHostId: z.string().min(1).max(256),
});
export type ExperimentScheduleTarget = z.infer<typeof ExperimentScheduleTargetSchema>;

export const SwarmScheduleTargetSchema = z.object({
  type: z.literal("swarm"),
  swarmId: z.string().min(1).max(256),
  workspaceId: z.string().min(1).max(256),
  targetHostId: z.string().min(1).max(256),
  policyRevision: z.number().int().positive(),
  definitionDigest: z.string().regex(/^[a-f0-9]{64}$/),
});
export type SwarmScheduleTarget = z.infer<typeof SwarmScheduleTargetSchema>;
export type SwarmScheduleExpiry = { expiresIn: string; expiresAt?: never } | { expiresAt: string; expiresIn?: never };

export const ScheduleTargetSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("agent"),
    agentId: z.guid(),
  }),
  z.object({
    type: z.literal("new-agent"),
    config: z.object({
      provider: AgentProviderSchema,
      cwd: z.string().trim().min(1),
      modeId: z.string().trim().min(1).optional(),
      model: z.string().trim().min(1).optional(),
      thinkingOptionId: z.string().trim().min(1).optional(),
      archiveOnFinish: z.boolean().optional(),
      isolation: z.enum(["local", "worktree"]).optional(),
      title: z.string().trim().min(1).nullable().optional(),
      providerOptions: z.record(z.string(), z.unknown()).optional(),
      // COMPAT(featureValues): added in v0.15.0, remove after 2027-05-01. Folded into providerOptions.
      featureValues: z.record(z.string(), z.unknown()).optional(),
      systemPrompt: z.string().optional(),
      mcpServers: z.record(z.string(), z.unknown()).optional(),
    }),
  }),
  ExperimentScheduleTargetSchema,
  SwarmScheduleTargetSchema,
]);
export type ScheduleTarget = z.infer<typeof ScheduleTargetSchema>;

export const ScheduleRunSchema = z.object({
  id: z.string(),
  scheduledFor: z.string(),
  startedAt: z.string(),
  endedAt: z.string().nullable(),
  status: z.enum(["running", "succeeded", "failed"]),
  agentId: z.guid().nullable(),
  workspaceId: z.string().nullable().optional(),
  experimentRunId: z.string().min(1).nullable().optional(),
  swarmRunId: z.string().min(1).nullable().optional(),
  output: z.string().nullable(),
  error: z.string().nullable(),
});
export type ScheduleRun = z.infer<typeof ScheduleRunSchema>;

export const StoredScheduleSchema = z.object({
  id: z.string(),
  name: z.string().nullable(),
  // Experiment and Swarm schedules have a bound definition and no agent prompt.
  prompt: z.string(),
  cadence: ScheduleCadenceSchema,
  target: ScheduleTargetSchema,
  status: ScheduleStatusSchema,
  createdAt: z.string(),
  updatedAt: z.string(),
  nextRunAt: z.string().nullable(),
  lastRunAt: z.string().nullable(),
  pausedAt: z.string().nullable(),
  expiresAt: z.string().nullable(),
  maxRuns: z.number().int().positive().nullable(),
  runs: z.array(ScheduleRunSchema),
});
export type StoredSchedule = z.infer<typeof StoredScheduleSchema>;

export const ScheduleSummarySchema = StoredScheduleSchema.omit({
  runs: true,
});
export type ScheduleSummary = z.infer<typeof ScheduleSummarySchema>;

interface ScheduleInputBase {
  name?: string | null;
  cadence: ScheduleCadence;
  expiresAt?: string | null;
  runOnCreate?: boolean | null;
}

export type CreateScheduleInput = ScheduleInputBase & (
  | { target: ExperimentScheduleTarget; prompt?: never; maxRuns: number }
  | (SwarmScheduleExpiry & { target: SwarmScheduleTarget; prompt?: never; maxRuns: number; runOnCreate?: false })
  | { target: Exclude<ScheduleTarget, ExperimentScheduleTarget | SwarmScheduleTarget>; prompt: string; maxRuns?: number | null }
);

export interface UpdateScheduleNewAgentConfig {
  provider?: string;
  model?: string | null;
  modeId?: string | null;
  thinkingOptionId?: string | null;
  archiveOnFinish?: boolean;
  isolation?: "local" | "worktree";
  cwd?: string;
}

export interface UpdateScheduleInput {
  id: string;
  name?: string | null;
  prompt?: string;
  cadence?: ScheduleCadence;
  newAgentConfig?: UpdateScheduleNewAgentConfig;
  maxRuns?: number | null;
  expiresAt?: string | null;
}

export interface ScheduleExecutionResult {
  agentId: string | null;
  output: string | null;
}
