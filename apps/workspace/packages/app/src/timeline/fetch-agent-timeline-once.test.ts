import { expect, test, vi } from "vitest";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { fetchAgentTimelineOnce } from "./fetch-agent-timeline-once";

type TimelinePage = Awaited<ReturnType<DaemonClient["fetchAgentTimeline"]>>;

test("concurrent identical timeline reads share one request", async () => {
  let resolvePage: (page: TimelinePage) => void = () => {};
  const page = new Promise<TimelinePage>((resolve) => {
    resolvePage = resolve;
  });
  const requests: Array<{ agentId: string; direction: string }> = [];
  const client = {
    fetchAgentTimeline: async (
      agentId: string,
      request: Parameters<DaemonClient["fetchAgentTimeline"]>[1],
    ) => {
      requests.push({ agentId, direction: request?.direction ?? "tail" });
      return page;
    },
  };
  const request = { direction: "tail" as const, limit: 100, projection: "projected" as const };

  const first = fetchAgentTimelineOnce(client, "agent", request);
  const second = fetchAgentTimelineOnce(client, "agent", request);
  resolvePage({ hasNewer: false } as TimelinePage);

  await expect(Promise.all([first, second])).resolves.toHaveLength(2);
  expect(requests).toEqual([{ agentId: "agent", direction: "tail" }]);
});

const rowLimit = "Whole-turn timeline exceeds the row limit.";
const byteLimit = "Whole-turn timeline exceeds the byte limit.";
const cursor = { epoch: "epoch-1", seq: 70 };

test.each([
  ["tail", rowLimit],
  ["before", byteLimit],
  ["after", byteLimit],
] as const)("recovers a bounded %s page once for concurrent readers", async (direction, message) => {
  const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    const page: TimelinePage = {
      requestId: "bounded-read",
      agentId: "agent",
      agent: null,
      projection: "projected",
      reset: false,
      staleCursor: false,
      gap: false,
      window: { minSeq: 1, maxSeq: 70, nextSeq: 71 },
      direction,
      epoch: cursor.epoch,
      startCursor: { ...cursor, seq: 45 },
      endCursor: { ...cursor, seq: 69 },
      hasOlder: true,
      hasNewer: false,
      entries: [],
      error: null,
    };
    const client = {
      fetchAgentTimeline: vi.fn<DaemonClient["fetchAgentTimeline"]>()
        .mockRejectedValueOnce(new Error(message))
        .mockResolvedValueOnce(page),
    };
    const request = {
      direction,
      ...(direction === "tail" ? {} : { cursor }),
      projection: "projected" as const,
      wholeTurns: true,
      limit: 100,
      requestId: "first-read",
    };

    const result = await Promise.all([
      fetchAgentTimelineOnce(client, "agent", request),
      fetchAgentTimelineOnce(client, "agent", request),
    ]);
    expect(result[0]).toBe(page);
    expect(result[1]).toBe(page);
    expect(client.fetchAgentTimeline.mock.calls).toEqual([
      ["agent", request],
      ["agent", { ...request, limit: 40, wholeTurns: false, requestId: undefined }],
    ]);
    expect(warning).toHaveBeenCalledOnce();
    expect(warning).toHaveBeenCalledWith(expect.any(String), { direction, reason: message });
  } finally {
    warning.mockRestore();
  }
});

test.each([
  [{}, "permission denied"],
  [{}, rowLimit + " Extra detail"],
  [{ mergeWindow: true }, rowLimit],
  [{ projection: "canonical" as const }, rowLimit],
  [{ wholeTurns: false }, rowLimit],
] as const)("does not change unrelated errors or an explicitly anchored/canonical fetch", async (override, message) => {
  const error = new Error(message);
  const client = { fetchAgentTimeline: vi.fn<DaemonClient["fetchAgentTimeline"]>()
    .mockRejectedValue(error) };
  const request = {
    direction: "before" as const, projection: "projected" as const, cursor, wholeTurns: true,
    ...override,
  };

  await expect(fetchAgentTimelineOnce(client, "agent", request)).rejects.toBe(error);
  expect(client.fetchAgentTimeline).toHaveBeenCalledExactlyOnceWith("agent", request);
});

test("a failed fallback is not retried again or cached", async () => {
  const boundedError = new Error("host disconnected");
  const page = { error: null, hasNewer: false } as TimelinePage;
  const client = { fetchAgentTimeline: vi.fn<DaemonClient["fetchAgentTimeline"]>()
    .mockRejectedValueOnce(new Error(byteLimit))
    .mockRejectedValueOnce(boundedError)
    .mockResolvedValueOnce(page) };
  const request = { direction: "tail", projection: "projected", wholeTurns: true, limit: 20 } as const;

  await expect(fetchAgentTimelineOnce(client, "agent", request)).rejects.toBe(boundedError);
  expect(client.fetchAgentTimeline.mock.calls).toEqual([
    ["agent", request],
    ["agent", { ...request, wholeTurns: false, requestId: undefined }],
  ]);
  await expect(fetchAgentTimelineOnce(client, "agent", request)).resolves.toBe(page);
  expect(client.fetchAgentTimeline).toHaveBeenLastCalledWith("agent", request);
});
