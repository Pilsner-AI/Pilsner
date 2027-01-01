import type { SwarmInspect } from "@getpaseo/protocol/swarm";

export interface ReviewerRecord {
  id: string;
  agentId: string;
  provider: string;
  model: string;
  title: string;
  report: string;
}

export function collectReviewers(detail: SwarmInspect, workspaceId: string, runId: string): ReviewerRecord[] {
  if (detail.swarm.workspaceId !== workspaceId || detail.runId !== runId ||
      !detail.runs.some((run) => run.id === runId && run.swarmId === detail.swarm.id)) return [];
  const latest = new Map<string, number>();
  const revisions = new Set<string>();
  const ambiguous = new Set<string>();
  const seen = new Set<string>();
  const repeated = new Set<string>();
  for (const {id, nodeId, attempt, runId: sourceRun} of detail.attempts) {
    if (sourceRun === runId) {
      latest.set(nodeId, Math.max(latest.get(nodeId) ?? 0, attempt));
      const key = JSON.stringify([nodeId, attempt]);
      if (revisions.has(key)) ambiguous.add(nodeId);
      revisions.add(key);
    }
    if (seen.has(id)) repeated.add(id);
    seen.add(id);
  }
  return detail.attempts.flatMap((attempt) => {
    const node = detail.swarm.nodes.find((entry) => entry.id === attempt.nodeId);
    const record = attempt.reviewer;
    const report = attempt.reviewerEvidence;
    if (!node || node.kind !== "review" || node.topology !== "local" ||
        attempt.status !== "completed" || attempt.runId !== runId ||
        node.pairedAgent || ambiguous.has(node.id) || latest.get(node.id) !== attempt.attempt ||
        repeated.has(attempt.id) || !record?.agentId.trim() || !record.provider.trim() ||
        record.agentId !== node.agentId || record.provider !== node.provider ||
        (attempt.agentId != null && record.agentId !== attempt.agentId) ||
        !record.model.trim() || !report?.trim() || new TextEncoder().encode(report).length > 4096) return [];
    return [{ id: attempt.id, agentId: record.agentId, provider: record.provider,
      model: record.model, title: node.title, report }];
  });
}

export function independentReviewers(left: ReviewerRecord, right: ReviewerRecord): boolean {
  return left.id !== right.id && left.agentId.trim() !== right.agentId.trim() &&
    left.model.trim().toLowerCase() !== right.model.trim().toLowerCase();
}

export const reviewControlLimit = 6;
export const quoteLimit = 512;
export const sourceReferenceLimit = 180;

export type Classification = "supports" | "disputes";
export type Claim = { finding: Classification | null; quote: string; reference?: string };
export const emptyClaim: Claim = { finding: null, quote: "" };
export type Control = { id: number; name: string; left: Claim; right: Claim };

export function supportedClaim(claim: Claim, report: string): Classification | null {
  return claim.finding && claim.quote.trim() && claim.quote.length <= quoteLimit &&
    report.includes(claim.quote) ? claim.finding : null;
}

export function comparisonResult(control: Control, left: ReviewerRecord, right: ReviewerRecord) {
  if (!independentReviewers(left, right)) return "Evidence incomplete";
  const a = supportedClaim(control.left, left.report);
  const b = supportedClaim(control.right, right.report);
  if (!a || !b) return "Evidence incomplete";
  if (a !== b) return "Dissent";
  return a === "supports" ? "Agreement: both support" : "Agreement: both dispute";
}

// Check boundaries in the original report, so clipping a quote cannot turn
// an absolute path, URL, or a longer location into a valid reference.
export function sourceReference(claim: Claim, report: string): string | null {
  const ref = claim.reference;
  if (!ref || ref.length > sourceReferenceLimit || !supportedClaim(claim, report)) return null;
  const parsed = /^([A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)*)(?::[1-9][0-9]{0,5})?$/.exec(ref);
  const path = parsed?.[1];
  if (!path || parsed[0] !== ref || (!path.includes("/") && !path.includes(".")) ||
      path.split("/").some((part) => part === "." || part === "..")) return null;
  const boundary = (char: string | undefined) => char === undefined || /^[\s`"'()\[\]{},;]$/.test(char);
  for (let start = report.indexOf(claim.quote); start >= 0; start = report.indexOf(claim.quote, start + 1)) {
    for (let offset = claim.quote.indexOf(ref); offset >= 0; offset = claim.quote.indexOf(ref, offset + 1)) {
      const position = start + offset;
      if (boundary(report[position - 1]) && boundary(report[position + ref.length])) return ref;
    }
  }
  return null;
}

// Compare complete pairs, never individual quotes. Equal wording from the two
// reviewers is still two attestations, and a different citation is new evidence.
export function repeatedEvidence(controls: Control[], left: ReviewerRecord, right: ReviewerRecord) {
  const first = new Map<string, Control>();
  const repeats = new Map<number, Control>();
  for (const control of controls) {
    if (comparisonResult(control, left, right) === "Evidence incomplete") continue;
    const sides = [[control.left, left], [control.right, right]] as const;
    if (sides.some(([claim, record]) => claim.reference && !sourceReference(claim, record.report))) continue;
    const key = JSON.stringify(sides.map(([claim, record]) =>
      [record.id, claim.finding, claim.quote, claim.reference || null]));
    const original = first.get(key);
    if (original) repeats.set(control.id, original);
    else first.set(key, control);
  }
  return repeats;
}

export function formatFollowUp(runId: string, controls: Control[], left: ReviewerRecord, right: ReviewerRecord): string | null {
  const repeats = repeatedEvidence(controls, left, right);
  const sections: string[] = [];
  for (const control of controls) {
    if (repeats.has(control.id) || comparisonResult(control, left, right) !== "Dissent") continue;
    const sides = [[control.left, left], [control.right, right]] as const;
    const entries: string[] = [];
    for (const [claim, record] of sides) {
      const ref = sourceReference(claim, record.report);
      if (claim.reference && !ref) return null;
      entries.push(
        `${record.title} / ${record.provider}: ${record.model} (attempt ${record.id}): ${claim.finding}`,
        ...(ref ? [`Reported source: ${ref}`] : []),
        "Exact quote:",
        claim.quote,
      );
    }
    const related = controls.filter((other) => repeats.get(other.id) === control);
    sections.push([`Dissent: ${control.name}`, ...related.map((other) => `Same evidence: ${other.name}`),
      ...entries].join("\n"));
  }
  return sections.length ? [`Swarm review follow-up (run ${runId})`, ...sections].join("\n\n") : null;
}
