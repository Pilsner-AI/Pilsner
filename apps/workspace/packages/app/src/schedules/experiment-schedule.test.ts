import { expect, it } from "vitest";
import { authorExperiment, DEFAULT_EXPERIMENT_FORM, runReview } from "@/components/experiment-ledger";
import { buildExperimentSchedule, experimentScheduleEligible } from "./experiment-schedule";
import { resolveScheduleTitle, scheduleProductName } from "@/utils/schedule-format";
import { resolveSchedule } from "./schedule-derivation";
import type { ScheduleSummary } from "@getpaseo/protocol/schedule/types";

const fixtureDefinition = authorExperiment({
  ...DEFAULT_EXPERIMENT_FORM, title: "Nightly size", objective: "Measure size", baseline: "a".repeat(40),
  allowedPaths: "src",
}, { serverId: "host-1", workspaceId: "workspace-1" }, "exp-1", "2026-12-29T00:00:00Z");
const options = { serverId: "host-1", workspaceId: "workspace-1", cadenceIndex: 1, count: "3", days: "7", now: Date.UTC(2026, 11, 29) };

it("creates a bounded pinned target with no agent provider or prompt", () => {
  expect(buildExperimentSchedule(fixtureDefinition, options)).toEqual({
    name: "Nightly size", target: { type: "experiment", experimentId: "exp-1", workspaceId: "workspace-1", targetHostId: "host-1" },
    cadence: { type: "every", everyMs: 86_400_000 }, maxRuns: 3,
    expiresAt: "2027-01-05T00:00:00.000Z", runOnCreate: false,
  });
  expect(() => buildExperimentSchedule(fixtureDefinition, { ...options, count: "33" })).toThrow(/1 to 32/);
  expect(() => buildExperimentSchedule(fixtureDefinition, { ...options, days: "1" })).toThrow(/duration longer than the cadence/);
  expect(experimentScheduleEligible({ ...fixtureDefinition, baselineCommit: "HEAD" }, "host-1", "workspace-1")).toBe(false);
  expect(experimentScheduleEligible({ ...fixtureDefinition, evaluator: { ...fixtureDefinition.evaluator, command: "python3 eval.py" } }, "host-1", "workspace-1")).toBe(false);
  expect(experimentScheduleEligible(fixtureDefinition, "other-host", "workspace-1")).toBe(false);
});

it("resolves experiment schedules distinctly without an agent directory", () => {
  const request = buildExperimentSchedule(fixtureDefinition, options);
  const schedule: ScheduleSummary = {
    ...request, id: "schedule", name: null, prompt: "", status: "paused",
    createdAt: "2026-12-29T00:00:00Z", updatedAt: "2026-12-29T00:00:00Z",
    nextRunAt: null, lastRunAt: null, pausedAt: "2026-12-29T00:00:00Z",
  };
  expect(scheduleProductName(schedule)).toBe("Experiment schedule");
  expect(resolveScheduleTitle(schedule)).toBe("Experiment exp-1");
  expect(resolveSchedule({
    schedule, serverId: options.serverId, now: options.now, agentsByKey: new Map(),
    projectNameByCwd: new Map(), agentDataLoaded: true,
  })).toEqual({ state: "paused", bucket: "runnable", target: { label: "Built-in experiment · workspace-1", provider: null } });
});

it("leaves Swarm-owned runs under workflow control while retaining cancellation", () => {
  const run = {
    id: "exprun_swarm_fixture", experimentId: fixtureDefinition.id, revision: 1,
    baselineCommit: fixtureDefinition.baselineCommit, spentSeconds: 0, spentCents: 0, attemptCount: 0, createdAt: "now",
  };
  expect(runReview(fixtureDefinition, { ...run, status: "running" }, [], []).controls).toEqual({
    pause: false, resume: false, retry: false, cancel: true, emergencyStop: true,
  });
  expect(runReview(fixtureDefinition, { ...run, status: "paused" }, [], []).controls.resume).toBe(false);
  expect(runReview(fixtureDefinition, { ...run, status: "crashed" }, [], []).controls.retry).toBe(false);
});
