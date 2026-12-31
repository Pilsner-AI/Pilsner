import { z } from "zod";
import {
  ScheduleCadenceSchema,
  ScheduleRunSchema,
  ScheduleSummarySchema,
  StoredScheduleSchema,
  ScheduleTargetSchema,
  ExperimentScheduleTargetSchema,
  SwarmScheduleTargetSchema,
} from "./types.js";

const ScheduleCreateNewAgentConfigSchema = ScheduleTargetSchema.options[1].shape.config;

const ScheduleCreateTargetSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("self"),
    agentId: z.guid(),
  }),
  z.object({
    type: z.literal("agent"),
    agentId: z.guid(),
  }),
  z.object({
    type: z.literal("new-agent"),
    config: ScheduleCreateNewAgentConfigSchema,
  }),
  ExperimentScheduleTargetSchema.extend({
    config: z.never().optional(),
    agentId: z.never().optional(),
    prompt: z.never().optional(),
  }),
  SwarmScheduleTargetSchema.extend({
    config: z.never().optional(),
    agentId: z.never().optional(),
    prompt: z.never().optional(),
  }),
]);

export const ScheduleCreateRequestSchema = z.object({
  type: z.literal("schedule/create"),
  requestId: z.string(),
  prompt: z.string().optional(),
  name: z.string().optional(),
  cadence: ScheduleCadenceSchema,
  target: ScheduleCreateTargetSchema,
  maxRuns: z.number().int().positive().optional(),
  expiresAt: z.string().optional(),
  expiresIn: z.string().trim().min(1).max(64).optional(),
  runOnCreate: z.boolean().optional(),
}).superRefine((value, ctx) => {
  const swarm = value.target.type === "swarm";
  if (swarm && value.runOnCreate) {
    ctx.addIssue({ code: "custom", path: ["runOnCreate"], message: "Start the Swarm separately after scheduling" });
  }
  if (swarm && ((value.expiresAt === undefined) === (value.expiresIn === undefined))) {
    ctx.addIssue({ code: "custom", path: ["expiresIn"], message: "Choose one expiry for the Swarm schedule" });
  }
  if (swarm && value.expiresAt !== undefined && !z.iso.datetime({ offset: true }).safeParse(value.expiresAt).success) {
    ctx.addIssue({ code: "custom", path: ["expiresAt"], message: "Use an expiry timestamp with a time zone" });
  }
  if (!swarm && value.target.type !== "experiment") {
    if (!value.prompt?.trim()) {
      ctx.addIssue({ code: "custom", path: ["prompt"], message: "An agent schedule requires a prompt" });
    }
    return;
  }
  if (swarm ? value.prompt !== undefined : value.prompt) {
    ctx.addIssue({ code: "custom", path: ["prompt"], message: "Workflow schedules cannot send prompts" });
  }
  if (value.maxRuns == null || value.maxRuns > 32) {
    ctx.addIssue({ code: "custom", path: ["maxRuns"], message: "Choose between 1 and 32 runs" });
  }
  if (value.cadence.type === "every" && value.cadence.everyMs < 60_000) {
    ctx.addIssue({ code: "custom", path: ["cadence"], message: "Allow at least a minute between runs" });
  }
});

export const ScheduleListRequestSchema = z.object({
  type: z.literal("schedule/list"),
  requestId: z.string(),
  pilsnerHeartbeatSummaries: z.literal(true).optional(),
});

export const ScheduleInspectRequestSchema = z.object({
  type: z.literal("schedule/inspect"),
  requestId: z.string(),
  scheduleId: z.string(),
});

export const ScheduleLogsRequestSchema = z.object({
  type: z.literal("schedule/logs"),
  requestId: z.string(),
  scheduleId: z.string(),
});

const hubScheduleId = z.string().min(1).max(128);
export const ScheduleHubGetRequestSchema = z.object({
  type: z.literal("schedule/hub-get"), requestId: z.string(), scheduleId: hubScheduleId,
});
export const ScheduleHubSetRequestSchema = z.object({
  type: z.literal("schedule/hub-set"), requestId: z.string(), scheduleId: hubScheduleId,
  enabled: z.boolean(), reviewedRequestId: z.string().min(1),
  allowPairedTransfers: z.literal(true).optional(),
});
export const HubExperimentScheduleStatusSchema = z.object({
  requestId: z.string().min(1), scheduleId: hubScheduleId,
  workspaceId: z.string().min(1), experimentId: z.string().min(1), targetHostId: z.string().min(1),
  workerId: z.string().min(1), hubOrigin: z.string().min(1),
  enabled: z.boolean(), health: z.enum(["disabled", "starting", "ready", "unavailable"]),
  lastPollAt: z.number().int().positive().optional(), lastRunId: z.string().min(1).optional(),
  reviewExpiresAt: z.number().int().positive(),
  allowPairedTransfers: z.literal(true).optional(),
});
export type HubExperimentScheduleStatus = z.infer<typeof HubExperimentScheduleStatusSchema>;
const scheduleHubResponse = z.union([HubExperimentScheduleStatusSchema, z.object({
  requestId: z.string(), error: z.string().min(1),
})]);
export const ScheduleHubGetResponseSchema = z.object({
  type: z.literal("schedule/hub-get/response"), payload: scheduleHubResponse,
});
export const ScheduleHubSetResponseSchema = z.object({
  type: z.literal("schedule/hub-set/response"), payload: scheduleHubResponse,
});

const swarmHubIdentifier = z.string().min(1).max(256);
const swarmHubTrigger = z.string().regex(/^[a-z][a-z0-9_-]{0,63}$/);
const swarmHubRevision = z.number().int().positive();
export const ScheduleSwarmHubGetRequestSchema = z.object({
  type: z.literal("schedule/swarm-hub-get"), requestId: z.string(), scheduleId: hubScheduleId,
});
export const ScheduleSwarmHubSetRequestSchema = z.object({
  type: z.literal("schedule/swarm-hub-set"), requestId: z.string(), scheduleId: hubScheduleId,
  reviewedRequestId: z.string().min(1), enabled: z.boolean(), trigger: swarmHubTrigger,
  revision: swarmHubRevision,
});
export const HubSwarmScheduleStatusSchema = z.object({
  requestId: z.string().min(1), scheduleId: hubScheduleId,
  workerId: swarmHubIdentifier, hubOrigin: z.string().min(1), workspaceId: swarmHubIdentifier,
  targetHostId: swarmHubIdentifier, swarmId: swarmHubIdentifier,
  definitionDigest: z.string().regex(/^[a-f0-9]{64}$/), policyRevision: swarmHubRevision,
  enabled: z.boolean(), runnable: z.boolean(), runCount: z.number().int().nonnegative(),
  maxRuns: z.number().int().min(1).max(32), expiresAt: z.iso.datetime({ offset: true }),
  reviewExpiresAt: z.number().int().positive(),
  health: z.enum(["disabled", "starting", "ready", "unavailable"]),
  trigger: swarmHubTrigger.optional(), revision: swarmHubRevision.optional(),
  lastRunId: swarmHubIdentifier.optional(), lastPollAt: z.number().int().positive().optional(),
});
export type HubSwarmScheduleStatus = z.infer<typeof HubSwarmScheduleStatusSchema>;
const swarmHubScheduleResponse = z.union([HubSwarmScheduleStatusSchema, z.object({
  requestId: z.string(), error: z.literal("unavailable"),
})]);
export const ScheduleSwarmHubGetResponseSchema = z.object({
  type: z.literal("schedule/swarm-hub-get/response"), payload: swarmHubScheduleResponse,
});
export const ScheduleSwarmHubSetResponseSchema = z.object({
  type: z.literal("schedule/swarm-hub-set/response"), payload: swarmHubScheduleResponse,
});

export const SchedulePauseRequestSchema = z.object({
  type: z.literal("schedule/pause"),
  requestId: z.string(),
  scheduleId: z.string(),
});

export const ScheduleResumeRequestSchema = z.object({
  type: z.literal("schedule/resume"),
  requestId: z.string(),
  scheduleId: z.string(),
});

export const ScheduleDeleteRequestSchema = z.object({
  type: z.literal("schedule/delete"),
  requestId: z.string(),
  scheduleId: z.string(),
});

export const ScheduleRunOnceRequestSchema = z.object({
  type: z.literal("schedule/run-once"),
  requestId: z.string(),
  scheduleId: z.string(),
});

const ScheduleUpdateNewAgentConfigSchema = z.object({
  provider: z.string().trim().min(1).optional(),
  model: z.string().trim().min(1).nullable().optional(),
  modeId: z.string().trim().min(1).nullable().optional(),
  thinkingOptionId: z.string().trim().min(1).nullable().optional(),
  archiveOnFinish: z.boolean().optional(),
  isolation: z.enum(["local", "worktree"]).optional(),
  cwd: z.string().trim().min(1).optional(),
});

export const ScheduleUpdateRequestSchema = z.object({
  type: z.literal("schedule/update"),
  requestId: z.string(),
  scheduleId: z.string(),
  name: z.string().nullable().optional(),
  prompt: z.string().min(1).optional(),
  cadence: ScheduleCadenceSchema.optional(),
  newAgentConfig: ScheduleUpdateNewAgentConfigSchema.optional(),
  maxRuns: z.number().int().positive().nullable().optional(),
  expiresAt: z.string().nullable().optional(),
});

export const ScheduleCreateResponseSchema = z.object({
  type: z.literal("schedule/create/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: ScheduleSummarySchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ScheduleListResponseSchema = z.object({
  type: z.literal("schedule/list/response"),
  payload: z.object({
    requestId: z.string(),
    schedules: z.array(ScheduleSummarySchema),
    error: z.string().nullable(),
  }),
});

export const ScheduleInspectResponseSchema = z.object({
  type: z.literal("schedule/inspect/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: StoredScheduleSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ScheduleLogsResponseSchema = z.object({
  type: z.literal("schedule/logs/response"),
  payload: z.object({
    requestId: z.string(),
    runs: z.array(ScheduleRunSchema),
    error: z.string().nullable(),
  }),
});

export const SchedulePauseResponseSchema = z.object({
  type: z.literal("schedule/pause/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: ScheduleSummarySchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ScheduleResumeResponseSchema = z.object({
  type: z.literal("schedule/resume/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: ScheduleSummarySchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ScheduleDeleteResponseSchema = z.object({
  type: z.literal("schedule/delete/response"),
  payload: z.object({
    requestId: z.string(),
    scheduleId: z.string(),
    error: z.string().nullable(),
  }),
});

export const ScheduleRunOnceResponseSchema = z.object({
  type: z.literal("schedule/run-once/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: StoredScheduleSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ScheduleUpdateResponseSchema = z.object({
  type: z.literal("schedule/update/response"),
  payload: z.object({
    requestId: z.string(),
    schedule: StoredScheduleSchema.nullable(),
    error: z.string().nullable(),
  }),
});
