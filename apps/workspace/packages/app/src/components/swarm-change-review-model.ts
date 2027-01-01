import type { DaemonClient } from "@getpaseo/client";
import type { AgentModelDefinition } from "@getpaseo/protocol/agent-types";
import type { AgentSnapshotPayload, CheckoutCommit } from "@getpaseo/protocol/messages";
import type { SwarmDefinition } from "@getpaseo/protocol/swarm";

export type Reviewer = { id: string; title: string; model: string };
export type ReviewSource = { sha: string; path: string };
const readOnlyOptions = { sandbox_mode: "read-only", approval_policy: "never", web_search: "disabled" } as const;

export function reviewerRequest(workspaceId: string, cwd: string, model: string, idempotencyKey: string) {
  return { workspaceId, idempotencyKey, config: {
    provider: "codex" as const, cwd, model, title: "Read-only reviewer", providerOptions: { ...readOnlyOptions },
  } };
}

export const validReviewModel = (model: string) => !!model.trim() && model.trim() === model &&
  new TextEncoder().encode(model).length <= 120 && !/[\x00-\x1f\x7f]/.test(model);
export const reviewQuestions = [
  "Does the change preserve the documented behavior?",
  "Does the change handle errors and recovery consistently?",
  "Are the instructions accurate and complete?",
] as const;

// Resolve aliases to one selectable host ID. An ambiguous or disabled reference
// must never count as another independent model.
export function reviewCatalog(models: AgentModelDefinition[]) {
  const references = new Map<string, string | null>();
  for (const entry of models) {
    if (entry.provider !== "codex") continue;
    const id = entry.isSelectable !== false && validReviewModel(entry.id) ? entry.id : null;
    for (const ref of [entry.id, ...(entry.aliases ?? [])]) {
      if (!validReviewModel(ref)) continue;
      references.set(ref, references.has(ref) && references.get(ref) !== id ? null : id);
    }
  }
  const ids = [...references.keys()].filter((id) => references.get(id) === id);
  const resolve = (ref: string) => {
    const id = references.get(ref);
    return id && references.get(id) === id ? id : null;
  };
  return { ids, resolve };
}

export async function loadReviewCatalog(client: Pick<DaemonClient, "listProviderModels">, cwd: string) {
  const result = await client.listProviderModels("codex", { cwd });
  const catalog = reviewCatalog(result.models ?? []);
  if (result.error || result.provider !== "codex" || !catalog.ids.length) {
    throw new Error("The host did not confirm any selectable Codex models.");
  }
  return catalog;
}

export function readOnlyReviewer(agent: AgentSnapshotPayload, workspaceId: string, cwd: string,
  catalog: ReturnType<typeof reviewCatalog>): Reviewer | null {
  const model = agent.model && catalog.resolve(agent.model);
  if (agent.workspaceId !== workspaceId || agent.cwd !== cwd || !agent.id || agent.archivedAt ||
      agent.background || agent.internal || agent.providerUnavailable || agent.provider !== "codex" ||
      !model ||
      !Object.entries(readOnlyOptions).every(([key, value]) => agent.options?.[key] === value)) return null;
  return { id: agent.id, title: agent.title?.trim() || agent.id, model };
}

export function reviewPaths(commit: CheckoutCommit): string[] {
  if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(commit.sha)) return [];
  return [...new Set(commit.files.map(file => file.path).filter(path =>
    path.length <= 160 && /^[A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)*$/.test(path) &&
    !path.split("/").some(part => part === "." || part === "..")))];
}

export function reviewLimits(minutes: string, cents: string) {
  if (!/^[1-9]\d?$/.test(minutes) || Number(minutes) > 60 ||
      !/^[1-9]\d{0,3}$/.test(cents) || Number(cents) > 2500) return null;
  return { wallClockSeconds: Number(minutes) * 60, providerBudgetCents: Number(cents) * 2,
    maxParallel: 2, maxChildren: 2, maxDepth: 1 };
}

export function distinctPair(a: Reviewer, b: Reviewer) {
  return a.id !== b.id && a.model.toLowerCase() !== b.model.toLowerCase();
}

export function changeReviewPlan(id: string, workspaceId: string, source: ReviewSource,
  pair: [Reviewer, Reviewer], question: typeof reviewQuestions[number],
  budget: NonNullable<ReturnType<typeof reviewLimits>>): SwarmDefinition {
  const now = new Date().toISOString();
  const prompt = [
    "Review only the change to this file in the specified commit, comparing it with its parent. Ignore later commits and uncommitted edits.",
    "Read only; do not modify files, run tests or use the network.",
    "Commit: " + source.sha, "File: " + source.path, question,
    "Report what the change supports or contradicts. Cite exact relative file paths and line numbers.",
    "If you cannot inspect this revision, state that limitation. Keep your report within 4 KiB.",
  ].join("\n");
  return {
    id, workspaceId, ownerId: "local-owner", title: "Compare " + source.path + " at " + source.sha.slice(0, 12),
    readOnlyReview: [
      {agentId: pair[0].id, provider: "codex", model: pair[0].model},
      {agentId: pair[1].id, provider: "codex", model: pair[1].model},
    ],
    createdAt: now, updatedAt: now, autoApproveThrough: 1, evaluatorRequired: false, budget,
    nodes: pair.map(({id: agentId, model}, index) => ({
      id: "review-" + (index + 1), title: "Review " + (index + 1) + ": " + model,
      kind: "review", riskClass: "r1", topology: "local", provider: "codex", agentId,
      prompt, maxAttempts: 1, reservedCents: budget.providerBudgetCents / 2, dependsOn: [], requiredArtifacts: [],
    })),
  };
}

export function isChangeReview(swarm: SwarmDefinition) {
  return !!swarm.readOnlyReview || swarm.id.startsWith("swarm_review_");
}

// Creation timestamps and ownership come from the host; all work and limits must round-trip.
export function matchesReviewPlan(plan: SwarmDefinition, saved: SwarmDefinition) {
  return saved.id === plan.id && saved.workspaceId === plan.workspaceId && saved.title === plan.title &&
    !!plan.readOnlyReview && plan.readOnlyReview.every((pin, i) => {
      const current = saved.readOnlyReview?.[i];
      return current?.agentId === pin.agentId && current.provider === pin.provider && current.model === pin.model;
    }) &&
    saved.autoApproveThrough === plan.autoApproveThrough && saved.evaluatorRequired === plan.evaluatorRequired &&
    (Object.keys(plan.budget) as (keyof typeof plan.budget)[]).every(key => plan.budget[key] === saved.budget[key]) &&
    saved.nodes.length === 2 && plan.nodes.length === 2 && plan.nodes.every((node, i) => {
      const next = saved.nodes[i];
      return next.id === node.id && next.title === node.title && next.kind === node.kind &&
        next.agentId === node.agentId && next.provider === node.provider && next.topology === "local" &&
        next.prompt === node.prompt && next.riskClass === node.riskClass && next.maxAttempts === 1 &&
        next.reservedCents === node.reservedCents && !next.dependsOn.length && !next.requiredArtifacts.length &&
        !next.pairedAgent && !next.pairedMeasurement && !next.hubMeasurement && !next.hostId && !next.experimentId;
    });
}

export async function checkReviewers(client: Pick<DaemonClient, "fetchAgent" | "listProviderModels">, swarm: SwarmDefinition, cwd?: string | null) {
  const refuse = () => { throw new Error("Reviewers changed or are unavailable. Check the host's selectable models and read-only settings, then prepare a new review."); };
  if (!cwd || swarm.nodes.length !== 2) return refuse();
  const catalog = await loadReviewCatalog(client, cwd).catch(refuse);
  const pair = await Promise.all(swarm.nodes.map(async (node, index) => {
    const pin = swarm.readOnlyReview?.[index];
    if (!node.agentId || node.kind !== "review" || node.provider !== "codex" || node.topology !== "local" ||
        node.maxAttempts !== 1 || node.dependsOn.length || !pin || pin.agentId !== node.agentId || pin.provider !== "codex") return refuse();
    const result = await client.fetchAgent(node.agentId).catch(() => null);
    const reviewer = result && readOnlyReviewer(result.agent, swarm.workspaceId, cwd, catalog);
    if (!reviewer || reviewer.id !== node.agentId || pin.model !== reviewer.model ||
        node.title !== "Review " + (index + 1) + ": " + reviewer.model) return refuse();
    return reviewer;
  }));
  if (!distinctPair(pair[0], pair[1])) refuse();
}
