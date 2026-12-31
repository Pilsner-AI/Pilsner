import type { ExperimentDefinition } from "@getpaseo/protocol/experiment";
import { BUILTIN_EVALUATOR } from "@/components/experiment-ledger";

export const experimentCadences = [
  { label: "Hourly", everyMs: 3_600_000 },
  { label: "Daily", everyMs: 86_400_000 },
  { label: "Weekly", everyMs: 604_800_000 },
] as const;

export function experimentScheduleEligible(definition: ExperimentDefinition, serverId: string, workspaceId: string) {
  return definition.topology === "local" && definition.targetHostId === serverId &&
    definition.workspaceId === workspaceId && definition.evaluator.command === BUILTIN_EVALUATOR &&
    definition.allowedCommands.length === 1 && definition.allowedCommands[0] === BUILTIN_EVALUATOR &&
    definition.providerAllowlist.length === 0 && definition.budget.providerBudgetCents === 0 &&
    /^(?:[a-fA-F0-9]{40}|[a-fA-F0-9]{64})$/.test(definition.baselineCommit);
}

function whole(raw: string, max: number, label: string) {
  const value = Number(raw);
  if (!/^\d+$/.test(raw.trim()) || !Number.isSafeInteger(value) || value < 1 || value > max) {
    throw new Error(`${label} must be a whole number from 1 to ${max}.`);
  }
  return value;
}

export function buildExperimentSchedule(
  definition: ExperimentDefinition, options: { serverId: string; workspaceId: string; cadenceIndex: number; count: string; days: string; now: number },
) {
  if (!experimentScheduleEligible(definition, options.serverId, options.workspaceId)) {
    throw new Error("Only a built-in experiment pinned to this host, workspace, and commit can recur.");
  }
  const cadence = experimentCadences[options.cadenceIndex];
  if (!cadence) throw new Error("Choose a cadence.");
  const maxRuns = whole(options.count, 32, "Run limit");
  const days = whole(options.days, 30, "Schedule duration");
  const duration = days * 86_400_000;
  if (duration <= cadence.everyMs) throw new Error("Choose a duration longer than the cadence.");
  return {
    name: definition.title,
    target: { type: "experiment" as const, experimentId: definition.id, workspaceId: options.workspaceId, targetHostId: options.serverId },
    cadence: { type: "every" as const, everyMs: cadence.everyMs },
    maxRuns, expiresAt: new Date(options.now + duration).toISOString(), runOnCreate: false,
  };
}

export function isSwarmExperimentRun(runId: string) {
  return runId.startsWith("exprun_swarm_");
}
