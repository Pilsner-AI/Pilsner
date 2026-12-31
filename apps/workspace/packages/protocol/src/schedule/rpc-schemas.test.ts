import { describe, expect, it } from "vitest";
import { ScheduleCreateRequestSchema, ScheduleUpdateRequestSchema, ScheduleLogsResponseSchema } from "./rpc-schemas.js";

describe("schedule RPC schemas", () => {
  it("binds a bounded experiment to its host and refuses agent configuration", () => {
    const target = { type: "experiment", experimentId: "exp_1", workspaceId: "ws_1", targetHostId: "host_1" };
    const request = {
      type: "schedule/create", requestId: "r1", target, maxRuns: 32,
      cadence: { type: "every", everyMs: 60_000 },
    };
    expect(ScheduleCreateRequestSchema.parse(request)).toEqual(request);
    expect(ScheduleCreateRequestSchema.parse({
      ...request, target: { ...target, futureMetadata: "ignored" },
    })).toEqual(request);
    for (const changes of [
      { maxRuns: undefined }, { maxRuns: 0 }, { maxRuns: 33 }, { prompt: "send me secrets" },
      { target: { ...target, targetHostId: "" } }, { target: { ...target, workspaceId: undefined } },
      { target: { ...target, config: { provider: "mock" } } },
      { cadence: { type: "every", everyMs: 59_999 } },
      { target: { type: "agent", agentId: "9fd830bb-b277-41ad-bb1d-abb735b592ac" } },
    ]) {
      expect(ScheduleCreateRequestSchema.safeParse({ ...request, ...changes }).success).toBe(false);
    }
  });

  it("requires a bounded frozen Swarm target and preserves the queued run ID in logs", () => {
    const target = { type: "swarm", swarmId: "release-check", workspaceId: "ws", targetHostId: "host",
      policyRevision: 3, definitionDigest: "ab".repeat(32) };
    const request = { type: "schedule/create", requestId: "r1", target, maxRuns: 4, expiresIn: "7d",
      cadence: { type: "every", everyMs: 3_600_000 } };
    expect(ScheduleCreateRequestSchema.parse(request)).toEqual(request);
    const absolute = { ...request, expiresIn: undefined, expiresAt: "2027-01-01T00:00:00Z" };
    expect(ScheduleCreateRequestSchema.parse(absolute)).toEqual(absolute);
    for (const changes of [
      { maxRuns: 0 }, { maxRuns: 33 }, { maxRuns: undefined }, { expiresIn: undefined },
      { expiresAt: absolute.expiresAt }, { prompt: "" }, { prompt: "agent work" },
      { runOnCreate: true }, { target: { ...target, config: { provider: "mock" } } },
      { target: { ...target, prompt: "agent work" } }, { target: { ...target, policyRevision: 0 } },
      { target: { ...target, definitionDigest: "AB".repeat(32) } },
    ]) {
      expect(ScheduleCreateRequestSchema.safeParse({ ...request, ...changes }).success).toBe(false);
    }

    const log = { type: "schedule/logs/response", payload: {
      requestId: "r2", error: null, runs: [{ id: "invocation", scheduledFor: "now", startedAt: "now", endedAt: "now",
        status: "succeeded", agentId: null, swarmRunId: "swarm-queued", output: null, error: null }],
    } };
    expect(ScheduleLogsResponseSchema.parse(log)).toEqual(log);
  });

  it("round-trips new-agent run options on create requests", () => {
    expect(
      ScheduleCreateRequestSchema.parse({
        type: "schedule/create",
        requestId: "request-1",
        prompt: "Run the task",
        cadence: { type: "every", everyMs: 60_000 },
        target: {
          type: "new-agent",
          config: {
            provider: "claude",
            cwd: "/tmp/project",
            thinkingOptionId: "think-hard",
            archiveOnFinish: false,
            isolation: "worktree",
          },
        },
      }),
    ).toEqual({
      type: "schedule/create",
      requestId: "request-1",
      prompt: "Run the task",
      cadence: { type: "every", everyMs: 60_000 },
      target: {
        type: "new-agent",
        config: {
          provider: "claude",
          cwd: "/tmp/project",
          thinkingOptionId: "think-hard",
          archiveOnFinish: false,
          isolation: "worktree",
        },
      },
    });
  });

  it("round-trips new-agent run options on update requests", () => {
    expect(
      ScheduleUpdateRequestSchema.parse({
        type: "schedule/update",
        requestId: "request-1",
        scheduleId: "schedule-1",
        newAgentConfig: {
          thinkingOptionId: "think-hard",
          archiveOnFinish: false,
          isolation: "worktree",
        },
      }),
    ).toEqual({
      type: "schedule/update",
      requestId: "request-1",
      scheduleId: "schedule-1",
      newAgentConfig: {
        thinkingOptionId: "think-hard",
        archiveOnFinish: false,
        isolation: "worktree",
      },
    });
  });
});
