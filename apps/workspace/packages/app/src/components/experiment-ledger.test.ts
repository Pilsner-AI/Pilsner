import type { ExperimentAttempt, ExperimentMetric, ExperimentRun } from "@getpaseo/protocol/experiment";
import { describe, expect, it } from "vitest";
import { authorExperiment, DEFAULT_EXPERIMENT_FORM, runReview, targetMet } from "./experiment-ledger";

const destination = { serverId: "host", workspaceId: "workspace" };
const now = "2026-12-29T12:00:00Z";
const defaultDefinition = () => authorExperiment(DEFAULT_EXPERIMENT_FORM, destination, "id", now);

describe("experiment authoring", () => {
  it("requires distinct, bounded literals in an approved input file", () => {
    const form = { ...DEFAULT_EXPERIMENT_FORM, candidateMode: "sweep" as const,
      sweepPath: "README.md", sweepFind: "old", sweepReplacements: "left\n right \n" };
    expect(authorExperiment(form, destination, "id", now).sweep).toEqual({
      path: "README.md", find: "old", replacements: ["left", " right "],
    });
    for (const invalid of [
      { sweepReplacements: "same\nsame" }, { sweepReplacements: "old" }, { sweepPath: "private.txt" },
      { sweepReplacements: "é".repeat(129) }, { sweepReplacements: "left\n\nright" },
      { sweepReplacements: Array.from({ length: 13 }, (_, i) => String(i)).join("\n") },
    ]) expect(() => authorExperiment({ ...form, ...invalid }, destination, "id", now)).toThrow();
    expect(defaultDefinition().sweep).toBeUndefined();
  });

  it("sends a committed README byte evaluator without provider costs", () => {
    expect(defaultDefinition()).toMatchObject({
      targetHostId: "host", workspaceId: "workspace", baselineCommit: "HEAD",
      allowedPaths: ["README.md"], allowedCommands: ["pilsner:source-bytes"], providerAllowlist: [],
      budget: { providerBudgetCents: 0 },
      evaluator: { command: "pilsner:source-bytes", protectedPaths: [], metricName: "bytes",
        direction: "lowerIsBetter", targetValue: null, tolerance: null },
    });
  });

  it("binds one literal Python path and rejects overlapping inputs and shell fragments", () => {
    const form = { ...DEFAULT_EXPERIMENT_FORM, evaluator: "python" as const,
      pythonPath: "checks/evaluate.py", allowedPaths: "src/a.txt\nREADME.md", direction: "higherIsBetter" as const,
      target: "-1.5", tolerance: "2e-3",
    };
    expect(authorExperiment(form, destination, "id", now)).toMatchObject({
      allowedCommands: ["python3 checks/evaluate.py"],
      evaluator: { protectedPaths: ["checks/evaluate.py"], command: "python3 checks/evaluate.py",
        direction: "higherIsBetter", targetValue: "-1.5", tolerance: "2e-3" },
    });
    for (const invalid of [
      { ...form, pythonPath: "checks/evaluate.py --option" },
      { ...form, pythonPath: "../unsafe.py" },
      { ...form, allowedPaths: "checks" },
      { ...form, baseline: "HEAD~1" },
      { ...form, maxAttempts: "1025" },
      { ...form, tolerance: "-1" },
    ]) {
      expect(() => authorExperiment(invalid, destination, "id", now)).toThrow();
    }
  });

  it("binds Bun to one protected JavaScript or TypeScript path and no provider budget", () => {
    const form = { ...DEFAULT_EXPERIMENT_FORM, evaluator: "bun" as const, metric: "score" };
    for (const bunPath of ["checks/score.js", "checks/score.ts"]) {
      expect(authorExperiment({ ...form, bunPath }, destination, "id", now)).toMatchObject({
        allowedCommands: ["bun " + bunPath], providerAllowlist: [],
        budget: { providerBudgetCents: 0 },
        evaluator: { command: "bun " + bunPath, metricName: "score", protectedPaths: [bunPath] },
      });
    }
    for (const bunPath of ["checks/score.ts --yes", "/checks/score.ts", "checks/-score.ts", "score.py"]) {
      expect(() => authorExperiment({ ...form, bunPath }, destination, "id", now)).toThrow();
    }
    expect(() => authorExperiment({ ...form, bunPath: "checks/score.ts", allowedPaths: "checks" },
      destination, "id", now)).toThrow();
  });
});

describe("experiment ledger decisions", () => {
  const run: ExperimentRun = {
    id: "run", experimentId: "id", status: "paused", revision: 3, baselineCommit: "baseline",
    spentSeconds: 1, spentCents: 0, attemptCount: 2, createdAt: now,
  };
  const attempt: ExperimentAttempt = { id: "current", runId: "run", attempt: 2, status: "measured" };
  const metric: ExperimentMetric = {
    id: "metric", runId: "run", attemptId: "current", name: "bytes", value: "15",
    direction: "lowerIsBetter", evaluatorVersion: "v1", createdAt: now,
  };

  it("only offers Keep for the latest measured attempt and the recorded evaluator", () => {
    const definition = defaultDefinition();
    definition.evaluator.targetValue = "14";
    definition.evaluator.tolerance = "1";
    expect(runReview(definition, run, [attempt], [metric])).toMatchObject({ review: true, keep: true });
    expect(runReview(definition, run, [attempt], [{ ...metric, value: "15.01" }]).keep).toBe(false);
    expect(runReview(definition, run, [attempt], [{ ...metric, evaluatorVersion: "old" }]).keep).toBe(false);
    expect(runReview(definition, run, [attempt, { ...attempt, id: "latest", attempt: 3, status: "crashed" }], [metric]).keep).toBe(false);
    expect(targetMet({ ...definition.evaluator, targetValue: null }, "15")).toBe(true);
    expect(targetMet({ ...definition.evaluator, targetValue: null }, "1e500")).toBe(false);
    expect(targetMet({ ...definition.evaluator, targetValue: "1e308", tolerance: "1e308" }, "15")).toBe(false);
  });

  it("binds Keep to a complete, unique winning trial and its own evaluation artifact", () => {
    const definition = { ...defaultDefinition(), sweep: { path: "README.md", find: "old", replacements: ["left", "right"] } };
    const sourceCommit = "e".repeat(40);
    const trials = ["19", "15", "16"].map((value, index) => ({ value, digest: String(index).repeat(64) }));
    const sweepResult = { sourceCommit, trials, selected: 1 };
    const measured = { ...attempt, metricValue: "15", candidateRevision: sourceCommit, sweepResult };
    const artifact = { id: "proof", runId: run.id, attemptId: attempt.id, kind: "evaluation", title: "Proof",
      digest: trials[1].digest, provenance: "Recorded by evaluator", createdAt: now };
    const review = (row: ExperimentAttempt, evidence = [artifact]) => runReview(definition, run, [row], [metric], evidence);
    expect(review(measured)).toMatchObject({ keep: true, sweepDigest: trials[1].digest });
    for (const row of [
      attempt, { ...measured, candidateRevision: "d".repeat(40) }, { ...measured, attempt: 1 },
      { ...measured, sweepResult: { ...sweepResult, selected: 0 } },
      { ...measured, sweepResult: { ...sweepResult, trials: trials.slice(0, 2) } },
      { ...measured, sweepResult: { ...sweepResult, trials: [trials[0], trials[1], { ...trials[2], value: "15" }] } },
      { ...measured, sweepResult: { ...sweepResult, trials: [trials[0], trials[1], { ...trials[2], value: "14" }] } },
    ]) expect(review(row)).toMatchObject({ keep: false, sweepDigest: undefined });
    expect(review(measured, []).keep).toBe(false);
    expect(review(measured, [{ ...artifact, digest: trials[2].digest }]).keep).toBe(false);
    expect(review(measured, [{ ...artifact, runId: "prior" }]).keep).toBe(false);
    expect(runReview(defaultDefinition(), run, [measured], [metric], [artifact]).keep).toBe(false);
  });

  it("gates pause, resume, retry, stop and emergency stop by progress and budget", () => {
    const definition = defaultDefinition();
    expect(runReview(definition, { ...run, status: "evaluating" }, [], []).controls).toEqual({
      pause: true, resume: false, retry: false, cancel: true, emergencyStop: true,
    });
    expect(runReview(definition, run, [], []).controls.resume).toBe(true);
    expect(runReview(definition, run, [attempt], []).controls.resume).toBe(false);
    expect(runReview(definition, { ...run, status: "crashed" }, [], []).controls.retry).toBe(true);
    expect(runReview(definition, { ...run, status: "crashed", attemptCount: 32 }, [], []).controls.retry).toBe(false);
    for (const status of ["canceled", "kept", "discarded"] as const) {
      expect(Object.values(runReview(definition, { ...run, status }, [attempt], [metric]).controls)).not.toContain(true);
    }
  });
});
