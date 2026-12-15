import type { WorkspaceEngine } from "./workspace-engine";

export interface TimelineBatchPosition {
  kind: "timeline" | "rewind" | "barrier";
  epoch: string;
  seq: number;
}

export function planTimelineRetirements(
  engine: WorkspaceEngine,
  retirements: readonly { seq: number; retireFromSeq: number }[],
): ((anchor: number) => boolean) | undefined {
  const ranges = engine<unknown>({
    kind: "timeline_retirements",
    ranges: retirements.map(({ seq, retireFromSeq }) => [retireFromSeq, seq]),
  });
  if (!Array.isArray(ranges)) return;
  let previousEnd = -1;
  for (const range of ranges) {
    if (
      !Array.isArray(range) ||
      range.length !== 2 ||
      !range.every(Number.isSafeInteger) ||
      range[0] <= previousEnd ||
      range[0] >= range[1]
    ) {
      return;
    }
    previousEnd = range[1];
  }
  return (anchor) => {
    if (!Number.isFinite(anchor)) return false;
    let low = 0;
    let high = ranges.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      const [start, end] = ranges[middle];
      if (anchor < start) high = middle;
      else if (anchor >= end) low = middle + 1;
      else return true;
    }
    return false;
  };
}

export type TimelineBatchAction = "overlay" | "append" | "start" | "reset" | "recover" | "drop";

const actions = new Set(["overlay", "append", "start", "reset", "recover", "drop"]);

interface TimelineBatchPlan {
  actions?: (TimelineBatchAction | null)[];
  order?: number[];
}

const MAX_REORDER_RUN = 64;

function fallbackOrder(epoch: string, events: (TimelineBatchPosition | null)[]): number[] | undefined {
  let order: number[] | undefined;
  for (let start = 0; start < events.length;) {
    const first = events[start];
    if (first && first.epoch !== epoch) break;
    if (first?.kind !== "timeline") {
      start++;
      continue;
    }
    let end = start + 1;
    let reordered = false;
    let valid = Number.isSafeInteger(first.seq) && first.seq >= 0;
    for (; end < events.length; end++) {
      const next = events[end];
      if (next?.kind !== "timeline" || next.epoch !== epoch) break;
      reordered ||= next.seq < events[end - 1]!.seq;
      valid &&= Number.isSafeInteger(next.seq) && next.seq >= 0;
    }
    if (valid && reordered && end - start <= MAX_REORDER_RUN) {
      order ??= events.map((_, index) => index);
      const sorted = order.slice(start, end).sort((a, b) => events[a]!.seq - events[b]!.seq);
      order.splice(start, sorted.length, ...sorted);
    }
    start = end;
  }
  return order;
}

export function planTimelineBatch(
  engine: WorkspaceEngine | undefined,
  cursor: { epoch: string; endSeq: number } | undefined,
  authoritative: boolean,
  events: (TimelineBatchPosition | null)[],
): TimelineBatchPlan | undefined {
  if (!events.some(Boolean)) return;
  const result = engine?.<TimelineBatchPlan>({
    kind: "timeline_batch",
    cursor: cursor ? { epoch: cursor.epoch, endSeq: cursor.endSeq } : null,
    authoritative,
    events,
    reconcile: true,
  });
  if (result?.actions?.length === events.length) {
    const { actions: decisions, order } = result;
    if (
      (order === undefined || (
        Array.isArray(order) && order.length === events.length && new Set(order).size === events.length
        && order.every((index) => Number.isInteger(index) && index >= 0 && index < events.length)
      ))
      && Array.isArray(decisions)
      && decisions.every((action, index) => (
        events[order?.[index] ?? index] === null ? action === null : actions.has(action!)
      ))
    ) return result;
  }
  return authoritative && cursor && events.length <= 4096
    ? { order: fallbackOrder(cursor.epoch, events) }
    : undefined;
}
