import {
  nextWorkspaceModelId,
  readWorkspaceEngine,
  type WorkspaceEngine,
} from "./workspace-engine";

interface Hit {
  seq: number;
  role: "user" | "assistant";
  count: number;
}

// Don't pay for an index or bridge calls on small searches.
const MIN_INDEXED_HITS = 1_024;
const MAX_INDEXED_HITS = 50_000;

export class ChatFindResults<T extends Hit> {
  private readonly id = nextWorkspaceModelId();
  private readonly slots: (T | undefined)[];
  private fallback: number[] | undefined;
  private engine: WorkspaceEngine | undefined;
  length: number;

  constructor(hits: T[], engine?: WorkspaceEngine) {
    this.slots = hits;
    this.length = hits.length;
    if (hits.length < MIN_INDEXED_HITS || hits.length > MAX_INDEXED_HITS) return;
    const candidate = engine ?? readWorkspaceEngine();
    if (
      candidate?.({
        kind: "chat_find",
        id: this.id,
        action: "start",
        hits: hits.map(({ seq, role, count }) => [seq, role, count]),
      }) === true
    ) {
      this.engine = candidate;
    }
  }

  dispose() {
    this.engine?.({ kind: "release", id: this.id });
    this.engine = undefined;
  }

  private orderedSlots() {
    // If a bridge fails mid-search, the surviving slots include all applied changes.
    this.dispose();
    return (this.fallback ??= this.slots.flatMap((hit, slot) => (hit ? [slot] : [])));
  }

  private call<R>(action: object) {
    return this.engine?.<R>({ kind: "chat_find", id: this.id, ...action });
  }

  at(rank: number): { slot: number; hit: T } {
    const slot = this.call<number>({ action: "at", rank }) ?? this.orderedSlots()[rank]!;
    return { slot, hit: this.slots[slot]! };
  }

  collapse(slot: number, after: number, through: number): number {
    const result = this.call<[number, number[]]>({ action: "collapse", slot, after, through });
    if (result) {
      const [rank, removed] = result;
      for (const candidate of removed) this.slots[candidate] = undefined;
      this.length -= removed.length;
      return rank;
    }
    const role = this.slots[slot]!.role;
    this.fallback = this.orderedSlots().filter((candidate) => {
      const hit = this.slots[candidate]!;
      const keep = candidate === slot || hit.role !== role || hit.seq <= after || hit.seq > through;
      if (!keep) this.slots[candidate] = undefined;
      return keep;
    });
    this.length = this.fallback.length;
    return this.fallback.indexOf(slot);
  }

  count(slot: number, count: number): [before: number, total: number] {
    this.slots[slot]!.count = count;
    const result = this.call<[number, number]>({ action: "count", slot, count });
    if (result) return result;
    let before = 0;
    let total = 0;
    for (const candidate of this.orderedSlots()) {
      if (candidate === slot) before = total;
      total += this.slots[candidate]!.count;
    }
    return [before, total];
  }

  remove(slot: number) {
    if (this.call<boolean>({ action: "remove", slot }) !== true) {
      const order = this.orderedSlots();
      order.splice(order.indexOf(slot), 1);
    }
    this.slots[slot] = undefined;
    this.length--;
  }
}
