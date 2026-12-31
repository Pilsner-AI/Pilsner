import { describe, expect, it } from "vitest";
import { ServerInfoStatusPayloadSchema } from "./messages.js";
import {
  ExperimentSweepResultSchema,
  ExperimentSweepSchema,
  WorkspaceExperimentControlRequestSchema,
  WorkspaceExperimentDecisionRequestSchema,
  WorkspaceExperimentInspectResponseSchema,
} from "./experiment.js";

describe("experiment wire contracts", () => {
  it("advertises the local Bun evaluator without requiring it on older hosts", () => {
    const server = { status: "server_info", serverId: "host", features: {} };
    expect(ServerInfoStatusPayloadSchema.parse(server).features?.experimentBunEvaluator).toBeUndefined();
    expect(ServerInfoStatusPayloadSchema.parse({
      ...server, features: { experimentBunEvaluator: true },
    }).features?.experimentBunEvaluator).toBe(true);
  });

  it("preserves bounded trial evidence and the exact reviewed digest without requiring it on older runs", () => {
    const definition = { path: "README.md", find: "old", replacements: ["new"] };
    expect(ExperimentSweepSchema.parse(definition)).toEqual(definition);
    expect(ExperimentSweepSchema.safeParse({ ...definition, replacements: [] }).success).toBe(false);
    expect(ExperimentSweepSchema.safeParse({ ...definition, replacements: Array(13).fill("x") }).success).toBe(false);
    const trials = [{ value: "5", digest: "a".repeat(64) }, { value: "4", digest: "b".repeat(64) }];
    const result = { trials, sourceCommit: "1".repeat(40), selected: 1 };
    expect(ExperimentSweepResultSchema.parse(result)).toEqual(result);
    expect(ExperimentSweepResultSchema.safeParse({ ...result, trials: [trials[0]] }).success).toBe(false);
    expect(ExperimentSweepResultSchema.safeParse({ ...result, sourceCommit: "1".repeat(41) }).success).toBe(false);
    const request = { type: "workspace.experiment.decision.request", requestId: "req", runId: "run",
      decision: "keep", reason: "Reviewed", idempotencyKey: "review" };
    expect(WorkspaceExperimentDecisionRequestSchema.parse(request)).toEqual(request);
    const decision = { ...request, sweepDigest: trials[1].digest };
    expect(WorkspaceExperimentDecisionRequestSchema.parse(decision)).toEqual(decision);
    expect(WorkspaceExperimentDecisionRequestSchema.safeParse({ ...request, sweepDigest: "x".repeat(64) }).success).toBe(false);
  });

  it("accepts a remote bounded launch", () => {
    const result = WorkspaceExperimentControlRequestSchema.safeParse({
      type: "workspace.experiment.control.request", requestId: "req-1", experimentId: "exp-1", action: "launch", targetHostId: "host-2",
    });
    expect(result.success).toBe(true);
  });

  it("requires an idempotency key for decisions", () => {
    expect(WorkspaceExperimentDecisionRequestSchema.safeParse({ type: "workspace.experiment.decision.request", requestId: "req-1", runId: "run-1", decision: "keep", reason: "metric improved" }).success).toBe(false);
  });

  it("keeps metrics and artifacts in the inspect snapshot", () => {
    const result = WorkspaceExperimentInspectResponseSchema.safeParse({ type: "workspace.experiment.inspect.response", payload: { requestId: "req-1", definition: { id: "exp-1", workspaceId: "wks-1", ownerId: "owner", title: "Bench", objective: "Improve", hypothesis: "Cache", baselineCommit: "abc", targetHostId: null, topology: "local", allowedPaths: ["src"], allowedCommands: ["cargo test"], providerAllowlist: [], budget: { wallClockSeconds: 60, providerBudgetCents: 100, computeSeconds: 60, maxAttempts: 1, maxArtifactBytes: 1000 }, evaluator: { command: "cargo test", metricName: "score", direction: "higherIsBetter", targetValue: null, tolerance: null, version: "v1", protectedPaths: ["tests"] }, createdAt: "now", updatedAt: "now" }, runs: [], attempts: [], metrics: [], artifacts: [] } });
    expect(result.success).toBe(true);
  });
});
