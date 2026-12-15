import type { WorkspaceEngine } from "./workspace-engine";

export interface TimelineBatchPosition {
  kind: "timeline" | "rewind";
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

export function planTimelineBatch(
  engine: WorkspaceEngine,
  cursor: { epoch: string; endSeq: number } | undefined,
  authoritative: boolean,
  events: (TimelineBatchPosition | null)[],
): (TimelineBatchAction | null)[] | undefined {
  if (!events.some(Boolean)) return;
  const result = engine<unknown>({
    kind: "timeline_batch",
    cursor: cursor ? { epoch: cursor.epoch, endSeq: cursor.endSeq } : null,
    authoritative,
    events,
  });
  if (
    Array.isArray(result) &&
    result.length === events.length &&
    result.every((action, index) => (events[index] === null ? action === null : actions.has(action)))
  ) {
    return result;
  }
}
