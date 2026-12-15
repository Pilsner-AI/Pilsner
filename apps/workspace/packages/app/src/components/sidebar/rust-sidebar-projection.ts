import type { SidebarWorkspaceEntry } from "@/hooks/use-sidebar-workspaces-list";
import {
  getSidebarEntryChanges,
  type SidebarStateBucket,
} from "@/hooks/sidebar-workspaces-view-model";
import { STATUS_BUCKET_ORDER } from "@/utils/sidebar-agent-state";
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

interface Move {
  ordinal: number;
  from: SidebarStateBucket | null;
  group: SidebarStateBucket | null;
  before: number | null;
}

type WireResult =
  | {
      visible: number[];
      groups: { status: SidebarStateBucket | null; keys: number[] }[];
      projectStatus: RustResult["projectStatus"];
    }
  | { moves: Move[] };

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
  private entries?: Input["entries"];
  private projectNames?: Input["projectNames"];
  private latest?: RustResult;
  private lookup: string[] = [];

  constructor(private readonly engine: WorkspaceEngine) {}

  dispose() {
    this.engine({ kind: "release", id: this.id });
    this.last = undefined;
    this.entries = undefined;
    this.projectNames = undefined;
    this.latest = undefined;
    this.lookup = [];
  }

  project(input: Input): RustResult | undefined {
    const fast = this.patch(input);
    if (fast) return fast;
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
      if (!rerank && old?.entry === row.entry && old.ordinal === row.ordinal)
        continue;
      const encoded = encodeRow(key, row, text, names, keys);
      if (!encoded) {
        this.dispose();
        return;
      }
      changed.push(encoded);
    }
    const removed = before
      ? [...before.keys()].filter((key) => !next.has(key))
      : [];
    const result = this.engine<WireResult>(
      request(this.id, input, changed, removed, false)
    );
    if (!result || "moves" in result) {
      this.dispose();
      return;
    }
    this.last = next;
    this.lookup = [...next.keys()];
    return this.accept(input, result);
  }

  private patch(input: Input): RustResult | undefined {
    if (
      !this.last ||
      !this.entries ||
      !this.latest ||
      !this.ranks ||
      input.mode === "project" ||
      input.projectNames !== this.projectNames ||
      input.entries.size !== this.entries.size
    )
      return;
    const delta =
      this.entries === input.entries
        ? []
        : getSidebarEntryChanges(this.entries, input.entries);
    const changed = [];
    if (delta) {
      if (delta.length > 32) return;
      for (const key of delta) {
        const entry = input.entries.get(key);
        const old = this.last.get(key);
        if (
          !entry ||
          !old ||
          old.name !== entry.name ||
          old.entry.projectViewKey !== entry.projectViewKey
        )
          return;
        changed.push([key, { ...old, entry }] as const);
      }
    } else {
      let ordinal = 0;
      for (const [key, entry] of input.entries) {
        const old = this.last.get(key);
        if (
          !old ||
          old.ordinal !== ordinal++ ||
          old.name !== entry.name ||
          old.entry.projectViewKey !== entry.projectViewKey
        )
          return;
        if (old.entry !== entry)
          changed.push([key, { ...old, entry }] as const);
        if (changed.length > 32) return;
      }
    }
    const encoded = changed.map(([key, row]) =>
      encodeRow(key, row, ...this.ranks!)
    );
    if (encoded.some((row) => !row)) return;
    const response = this.engine<WireResult>(
      request(this.id, input, encoded, [], true)
    );
    if (!response) {
      this.dispose();
      return;
    }
    for (const [key, row] of changed) this.last.set(key, row);
    return this.accept(input, response);
  }

  private accept(input: Input, result: WireResult): RustResult {
    this.entries = input.entries;
    this.projectNames = input.projectNames;
    if ("moves" in result && this.latest) {
      const before = this.latest;
      if (result.moves.length === 0) return before;
      const groups = new Map(
        before.groups.map((group) => [group.status, group.keys])
      );
      const updated = new Map<SidebarStateBucket | null, string[]>();
      const edit = (bucket: SidebarStateBucket | null) => {
        let keys = updated.get(bucket);
        if (!keys) {
          keys = [...(groups.get(bucket) ?? [])];
          updated.set(bucket, keys);
        }
        return keys;
      };
      for (const move of result.moves) {
        const from = edit(move.from);
        const i = from.indexOf(this.lookup[move.ordinal]);
        if (i >= 0) from.splice(i, 1);
      }
      for (const move of result.moves) {
        const target = edit(move.group);
        const i =
          move.before === null ? -1 : target.indexOf(this.lookup[move.before]);
        target.splice(i < 0 ? target.length : i, 0, this.lookup[move.ordinal]);
      }
      const order: (SidebarStateBucket | null)[] =
        input.mode === "status" ? [...STATUS_BUCKET_ORDER] : [null];
      return (this.latest = {
        ...before,
        groups: order.flatMap((status) => {
          const keys = updated.get(status) ?? groups.get(status);
          return keys?.length ? [{ status, keys }] : [];
        }),
      });
    }
    if ("moves" in result) throw new Error("Sidebar patch has no baseline");
    return (this.latest = {
      visible: result.visible.map((ordinal) => this.lookup[ordinal]),
      groups: result.groups.map((group) => ({
        status: group.status,
        keys: group.keys.map((ordinal) => this.lookup[ordinal]),
      })),
      projectStatus: result.projectStatus,
    });
  }

  private ranks?: [
    Map<string, number>,
    Map<string, number>,
    Map<string, number>
  ];
}

function encodeRow(
  key: string,
  row: RowKey,
  text: Map<string, number>,
  names: Map<string, number>,
  keys: Map<string, number>
) {
  const { entry } = row;
  const statusEntered = finiteTime(entry.statusEnteredAt);
  const created = finiteTime(entry.createdAt);
  const lastPrompt = finiteTime(entry.lastUserMessageAt);
  if ([statusEntered, created, lastPrompt].some(Number.isNaN)) return;
  return {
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
  };
}

function request(
  id: number,
  input: Input,
  changed: unknown[],
  removed: string[],
  incremental: boolean
) {
  return {
    kind: "sidebar",
    id,
    removed,
    changed,
    incremental,
    query: {
      mode: input.mode,
      sort: input.sort ?? "name",
      showBackground: input.showBackground,
      projects: input.projects,
      labels: input.labels,
      pinned: input.pinned,
    },
  };
}
