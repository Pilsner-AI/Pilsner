// Pilsner swarm authoring.
import type { SwarmBudgetSchema, SwarmNode } from "@getpaseo/protocol/swarm";
import type { z } from "zod";

export const SWARM_PARALLEL_LIMIT = 16;

export function normalizeSwarmArtifactKinds(kinds: string[]): string[] {
  return [...new Set(kinds.map((kind) => kind === "test-report" ? "test" : kind))];
}

type Budget = z.infer<typeof SwarmBudgetSchema>;

export function parseSwarmBudget(
  base: Budget,
  minutes: string,
  dollars: string,
  parallel: string,
): Budget {
  const minuteInput = minutes.trim();
  const wallClockSeconds = Math.round(Number(minuteInput) * 60);
  if (!/^(?:\d+(?:\.\d*)?|\.\d+)$/.test(minuteInput) || wallClockSeconds < 1 || wallClockSeconds > 86_400) {
    throw new Error("Enter a wall clock budget between 1 second and 24 hours, in minutes.");
  }

  const amount = dollars.trim();
  if (!/^(?:\d+(?:\.\d{0,2})?|\.\d{1,2})$/.test(amount) || Number(amount) > 100_000) {
    throw new Error("Enter a provider budget from $0 to $100,000 with up to two decimal places.");
  }
  const [whole, fraction = ""] = amount.split(".");
  const providerBudgetCents = Number(whole) * 100 + Number(fraction.padEnd(2, "0"));
  const maxParallel = Number(parallel);
  if (!/^\d+$/.test(parallel.trim()) || maxParallel < 1 || maxParallel > SWARM_PARALLEL_LIMIT) {
    throw new Error(`Enter a parallel child limit from 1 to ${SWARM_PARALLEL_LIMIT}.`);
  }
  return { ...base, wallClockSeconds, providerBudgetCents, maxParallel };
}

// A new edge closes a cycle if its prerequisite can already reach the target
// by following prerequisites, even when those nodes are far apart in the list.
export function canAddPrerequisite(nodes: SwarmNode[], targetId: string, prerequisiteId: string): boolean {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const target = byId.get(targetId);
  if (!target || !byId.has(prerequisiteId) || target.dependsOn.includes(prerequisiteId)) return false;

  const pending = [prerequisiteId];
  const visited = new Set<string>();
  while (pending.length) {
    const id = pending.pop()!;
    if (id === targetId) return false;
    if (visited.has(id)) continue;
    visited.add(id);
    for (const dependency of byId.get(id)?.dependsOn ?? []) pending.push(dependency);
  }
  return true;
}

export function removeSwarmNode(nodes: SwarmNode[], id: string): SwarmNode[] {
  return nodes.filter((node) => node.id !== id).map((node) =>
    node.dependsOn.includes(id)
      ? { ...node, dependsOn: node.dependsOn.filter((dependency) => dependency !== id) }
      : node,
  );
}

export function moveSwarmNode(nodes: SwarmNode[], id: string, beforeId: string | null): SwarmNode[] {
  const moved = nodes.find((node) => node.id === id);
  if (!moved || id === beforeId) return nodes;
  const remaining = nodes.filter((node) => node.id !== id);
  const index = beforeId === null ? remaining.length : remaining.findIndex((node) => node.id === beforeId);
  if (index < 0 || nodes[index] === moved) return nodes;
  return [...remaining.slice(0, index), moved, ...remaining.slice(index)];
}

export function swarmNodeColumns(nodes: SwarmNode[]): SwarmNode[][] {
  const remaining = new Map(nodes.map((node) => [node.id, node]));
  const columns: SwarmNode[][] = [];
  while (remaining.size) {
    const ready = [...remaining.values()].filter((node) =>
      node.dependsOn.every((dependency) => !remaining.has(dependency)),
    );
    if (!ready.length) return [...columns, [...remaining.values()]];
    columns.push(ready);
    for (const node of ready) remaining.delete(node.id);
  }
  return columns;
}
