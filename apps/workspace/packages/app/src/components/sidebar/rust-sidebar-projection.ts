import type { SidebarWorkspaceEntry } from "@/hooks/use-sidebar-workspaces-list";
import type { SidebarStateBucket } from "@/hooks/sidebar-workspaces-view-model";
import { compareNames, compareText } from "@/utils/collation";
import { workspaceLabelKey } from "@getpaseo/protocol/workspace-labels";
import {
  nextWorkspaceModelId,
  type WorkspaceEngine,
} from "@/runtime/workspace-engine";
import type { SidebarGroupMode } from "@/stores/sidebar-view-store";
import type { UngroupedSort } from "./sidebar-sort";

interface Input {
  entries: ReadonlyMap<string, SidebarWorkspaceEntry>;
  projectNames: ReadonlyMap<string, string>;
  mode: SidebarGroupMode;
  sort: UngroupedSort | undefined;
  showBackground: boolean;
  projects: readonly string[];
  labels: readonly string[];
  pinned: readonly string[];
}

interface RowKey {
  entry: SidebarWorkspaceEntry;
  ordinal: number;
  name: string;
  project: string;
}

interface RustResult {
  visible: string[];
  groups: { status: SidebarStateBucket | null; keys: string[] }[];
  projectStatus: [string, SidebarStateBucket][];
}

const finiteTime = (date: Date | null): number | null =>
  date?.getTime() ?? null;

function collationRanks(
  values: Iterable<string>,
  compare: (a: string, b: string) => number
) {
  const sorted = [...new Set(values)].sort(compare);
  const ranks = new Map<string, number>();
  let rank = 0;
  for (let i = 0; i < sorted.length; i++) {
    if (i > 0 && compare(sorted[i - 1], sorted[i]) !== 0) rank++;
    ranks.set(sorted[i], rank);
  }
  return ranks;
}

export class RustSidebarProjection {
  private id = nextWorkspaceModelId();
  private last: Map<string, RowKey> | undefined;

  constructor(private readonly engine: WorkspaceEngine) {}

  dispose() {
    this.engine({ kind: "release", id: this.id });
    this.last = undefined;
  }

  project(input: Input): RustResult | undefined {
    const before = this.last;
    const next = new Map<string, RowKey>();
    let rerank = !before || before.size !== input.entries.size;
    let ordinal = 0;
    for (const [key, entry] of input.entries) {
      const project = input.projectNames.get(entry.projectViewKey) ?? "";
      const old = before?.get(key);
      if (!old || old.name !== entry.name || old.project !== project)
        rerank = true;
      next.set(key, { entry, ordinal: ordinal++, name: entry.name, project });
    }
    const members = rerank ? [...next.values()] : [];
    const textRanks = rerank
      ? collationRanks(
          members.flatMap(({ name, project }) => [name, project]),
          compareText
        )
      : undefined;
    const nameRanks = rerank
      ? collationRanks(
          members.map(({ name }) => name),
          compareNames
        )
      : undefined;
    const keyRanks = rerank
      ? collationRanks(next.keys(), compareText)
      : undefined;
    // Rank tables survive status-only changes. Rebuilding them after a name or identity
    // update also lets us preserve locale equivalence (e.g. non-identical names collating equal).
    if (textRanks && nameRanks && keyRanks)
      this.ranks = [textRanks, nameRanks, keyRanks];
    if (!this.ranks) return;
    const [text, names, keys] = this.ranks;
    const changed = [];
    for (const [key, row] of next) {
      const old = before?.get(key);
      const { entry } = row;
      if (!rerank && old?.entry === entry && old.ordinal === row.ordinal)
        continue;
      const statusEntered = finiteTime(entry.statusEnteredAt);
      const created = finiteTime(entry.createdAt);
      const lastPrompt = finiteTime(entry.lastUserMessageAt);
      if ([statusEntered, created, lastPrompt].some(Number.isNaN)) {
        this.dispose();
        return;
      }
      changed.push({
        key,
        project: entry.projectViewKey,
        status: entry.statusBucket,
        statusEntered,
        created,
        lastPrompt,
        background: entry.background === true,
        labels: (entry.labels ?? []).map(workspaceLabelKey).filter(Boolean),
        projectRank: text.get(row.project)!,
        displayRank: names.get(row.name)!,
        textRank: text.get(row.name)!,
        keyRank: keys.get(key)!,
        ordinal: row.ordinal,
      });
    }
    const removed = before
      ? [...before.keys()].filter((key) => !next.has(key))
      : [];
    const result = this.engine<{
      visible: number[];
      groups: { status: SidebarStateBucket | null; keys: number[] }[];
      projectStatus: RustResult["projectStatus"];
    }>({
      kind: "sidebar",
      id: this.id,
      removed,
      changed,
      query: {
        mode: input.mode,
        sort: input.sort ?? "name",
        showBackground: input.showBackground,
        projects: input.projects,
        labels: input.labels,
        pinned: input.pinned,
      },
    });
    if (!result) {
      this.dispose();
      return;
    }
    this.last = next;
    const lookup = [...next.keys()];
    return {
      visible: result.visible.map((key) => lookup[key]),
      groups: result.groups.map((group) => ({
        status: group.status, keys: group.keys.map((key) => lookup[key]),
      })),
      projectStatus: result.projectStatus,
    };
  }

  private ranks?: [
    Map<string, number>,
    Map<string, number>,
    Map<string, number>
  ];
}
