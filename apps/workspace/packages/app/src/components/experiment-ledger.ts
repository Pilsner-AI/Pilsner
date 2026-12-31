import type {
  ExperimentArtifact,
  ExperimentAttempt,
  ExperimentDefinition,
  ExperimentMetric,
  ExperimentRun,
} from "@getpaseo/protocol/experiment";

export const BUILTIN_EVALUATOR = "pilsner:source-bytes";
export const BUN_EVALUATOR_PREFIX = "bun ";

export const DEFAULT_EXPERIMENT_FORM = {
  title: "New bounded experiment",
  objective: "Improve a measurable result",
  hypothesis: "",
  baseline: "HEAD",
  allowedPaths: "README.md",
  candidateMode: "single" as "single" | "sweep",
  sweepPath: "",
  sweepFind: "",
  sweepReplacements: "",
  evaluator: "builtin" as "builtin" | "python" | "bun",
  pythonPath: "",
  bunPath: "",
  metric: "score",
  direction: "lowerIsBetter" as "lowerIsBetter" | "higherIsBetter",
  version: "v1",
  target: "",
  tolerance: "",
  wallClockSeconds: "1800",
  computeSeconds: "1800",
  maxAttempts: "32",
  maxArtifactBytes: "67108864",
};
export type ExperimentForm = typeof DEFAULT_EXPERIMENT_FORM;

function path(value: string): boolean {
  return value.length <= 512 && /^[A-Za-z0-9_.\-/]+$/.test(value) &&
    value.split("/").every((part) => part.length && part !== "." && part !== ".." && part !== ".git");
}

function decimal(value: string): number | null {
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value)) return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function numberField(value: string, min: number, max: number, label: string): number {
  const parsed = Number(value);
  if (!/^\d+$/.test(value) || !Number.isSafeInteger(parsed) || parsed < min || parsed > max) {
    throw new Error(label + " must be a whole number between " + min + " and " + max + ".");
  }
  return parsed;
}

export function authorExperiment(
  input: ExperimentForm,
  destination: { serverId: string; workspaceId: string },
  id: string,
  now: string,
): ExperimentDefinition {
  const title = input.title.trim();
  const objective = input.objective.trim();
  const hypothesis = input.hypothesis.trim();
  if (!title || title.length > 256) throw new Error("Enter an experiment title of up to 256 characters.");
  if (!objective || objective.length > 8192) throw new Error("Enter an objective of up to 8192 characters.");
  if (hypothesis.length > 8192) throw new Error("Enter a hypothesis of up to 8192 characters.");
  const baselineCommit = input.baseline.trim() || "HEAD";
  if (baselineCommit !== "HEAD" && !/^(?:[A-Fa-f0-9]{40}|[A-Fa-f0-9]{64})$/.test(baselineCommit)) {
    throw new Error("Use HEAD or a full baseline commit ID.");
  }
  const allowedPaths = input.allowedPaths.split(/\r?\n/).map((item) => item.trim()).filter(Boolean);
  if (!allowedPaths.length || allowedPaths.length > 64 || allowedPaths.some((item) => !path(item)) ||
      new Set(allowedPaths).size !== allowedPaths.length) {
    throw new Error("Enter up to 64 distinct workspace-relative paths, one per line.");
  }
  const bun = input.evaluator === "bun";
  const script = (bun ? input.bunPath : input.pythonPath).trim();
  const custom = input.evaluator !== "builtin";
  if (custom && (!path(script) || script.split("/").some((part) => part.startsWith("-")) ||
      !(bun ? /\.(js|ts)$/.test(script) : script.endsWith(".py")))) {
    throw new Error(bun ? "Choose a protected Bun file using a workspace-relative .js or .ts path."
      : "Choose a protected Python file using a workspace-relative .py path.");
  }
  if (custom && allowedPaths.some((item) => item === script ||
      script.startsWith(item + "/") || item.startsWith(script + "/"))) {
    throw new Error("The evaluator file must be separate from the selected inputs.");
  }
  const metricName = custom ? input.metric.trim() : "bytes";
  const version = input.version.trim();
  if (!metricName || metricName.length > 256) throw new Error("Enter an evaluator metric name.");
  if (!version || version.length > 256) throw new Error("Enter an evaluator version.");
  const targetValue = input.target.trim() || null;
  const tolerance = input.tolerance.trim() || null;
  if (targetValue !== null && decimal(targetValue) === null) throw new Error("The target must be a finite number.");
  if (tolerance !== null && (decimal(tolerance) ?? -1) < 0) throw new Error("Tolerance must be a nonnegative finite number.");
  if (targetValue !== null && tolerance !== null &&
      !Number.isFinite(Number(targetValue) + (custom && input.direction === "higherIsBetter" ? -1 : 1) * Number(tolerance))) {
    throw new Error("Choose a finite target and tolerance threshold.");
  }
  const command = custom ? (bun ? BUN_EVALUATOR_PREFIX : "python3 ") + script : BUILTIN_EVALUATOR;
  let sweep: ExperimentDefinition["sweep"];
  if (input.candidateMode === "sweep") {
    const sweepPath = input.sweepPath.trim();
    if (!allowedPaths.includes(sweepPath)) {
      throw new Error("Choose a file listed in Committed input paths.");
    }
    const find = input.sweepFind;
    const replacements = input.sweepReplacements.split(/\r?\n/);
    if (replacements.at(-1) === "") replacements.pop();
    const literal = (value: string) => !!value.trim() && !/\p{Cc}/u.test(value) &&
      new TextEncoder().encode(value).length <= 256;
    if (!literal(find)) throw new Error("Enter the exact original text, up to 256 bytes on one line.");
    if (!replacements.length || replacements.length > 12 || !replacements.every(literal) ||
        new Set([find, ...replacements]).size !== replacements.length + 1) {
      throw new Error("Enter 1 to 12 different alternatives, one per line, up to 256 bytes each.");
    }
    sweep = { path: sweepPath, find, replacements };
  }
  return {
    id, workspaceId: destination.workspaceId, ownerId: "local-owner",
    ...(sweep ? { sweep } : {}),
    title, objective, hypothesis, baselineCommit, targetHostId: destination.serverId, topology: "local",
    allowedPaths, allowedCommands: [command], providerAllowlist: [],
    budget: {
      wallClockSeconds: numberField(input.wallClockSeconds, 1, 604800, "Wall clock"),
      providerBudgetCents: 0,
      computeSeconds: numberField(input.computeSeconds, 1, 604800, "Compute"),
      maxAttempts: numberField(input.maxAttempts, 1, 1024, "Attempts"),
      maxArtifactBytes: numberField(input.maxArtifactBytes, 1, 1073741824, "Artifact bytes"),
    },
    evaluator: { command, metricName, direction: custom ? input.direction : "lowerIsBetter",
      targetValue, tolerance, version, protectedPaths: custom ? [script] : [] },
    createdAt: now, updatedAt: now,
  };
}

export function targetMet(evaluator: ExperimentDefinition["evaluator"], value: string | null | undefined): boolean {
  const actual = value == null ? null : decimal(value);
  if (actual === null) return false;
  if (evaluator.targetValue == null) return true;
  const target = decimal(evaluator.targetValue);
  const tolerance = evaluator.tolerance == null ? 0 : decimal(evaluator.tolerance);
  if (target === null || tolerance === null || tolerance < 0) return false;
  const lower = evaluator.direction === "lowerIsBetter";
  const boundary = lower ? target + tolerance : target - tolerance;
  return Number.isFinite(boundary) && (lower ? actual <= boundary : actual >= boundary);
}

export function runReview(
  definition: ExperimentDefinition,
  run: ExperimentRun,
  attempts: ExperimentAttempt[],
  metrics: ExperimentMetric[],
  artifacts: ExperimentArtifact[] = [],
) {
  const attempt = attempts.filter((item) => item.runId === run.id)
    .reduce<ExperimentAttempt | undefined>((last, item) => !last || item.attempt > last.attempt ? item : last, undefined);
  const metric = metrics.find((item) => item.runId === run.id &&
    item.attemptId === attempt?.id && item.name === definition.evaluator.metricName &&
    item.evaluatorVersion === definition.evaluator.version && item.direction === definition.evaluator.direction);
  const measured = attempt?.status === "measured";
  const sweep = attempt?.sweepResult;
  const winningTrial = sweep?.trials[sweep.selected];
  const score = winningTrial && decimal(winningTrial.value);
  const sweepDigest = definition.sweep && sweep && attempt?.attempt === run.attemptCount &&
    attempt.runId === run.id && run.experimentId === definition.id &&
    sweep.sourceCommit === attempt.candidateRevision && /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(sweep.sourceCommit) &&
    sweep.trials.length === definition.sweep.replacements.length + 1 && sweep.selected > 0 &&
    winningTrial && score != null && winningTrial.value === metric?.value && attempt.metricValue === metric.value &&
    new Set(sweep.trials.map(trial => trial.digest)).size === sweep.trials.length &&
    sweep.trials.every((trial, index) => {
      const other = decimal(trial.value);
      return /^[0-9a-f]{64}$/.test(trial.digest) && other != null && (index === sweep.selected ||
        (definition.evaluator.direction === "lowerIsBetter" ? other > score : other < score));
    }) &&
    artifacts.some(item => item.runId === run.id && item.attemptId === attempt.id &&
      item.kind === "evaluation" && item.digest === winningTrial.digest)
    ? winningTrial.digest : undefined;
  const review = run.status === "paused" && measured;
  const budget = run.attemptCount < definition.budget.maxAttempts &&
    run.spentSeconds < definition.budget.wallClockSeconds &&
    run.spentSeconds < definition.budget.computeSeconds;
  const ownedBySwarm = run.id.startsWith("exprun_swarm_");
  const progress = run.status === "running" || run.status === "evaluating";
  return {
    attempt, metric, review, sweepDigest,
    keep: review && metric !== undefined && targetMet(definition.evaluator, metric.value) &&
      (definition.sweep ? !!sweepDigest : !sweep),
    controls: {
      pause: !ownedBySwarm && progress,
      resume: !ownedBySwarm && run.status === "paused" && !measured && budget,
      retry: !ownedBySwarm && run.status === "crashed" && budget,
      cancel: progress || run.status === "paused",
      emergencyStop: progress || run.status === "paused",
    },
  };
}
