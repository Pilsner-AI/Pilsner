import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { TIMELINE_FETCH_PAGE_SIZE } from "./timeline-fetch-policy";

type TimelineClient = Pick<DaemonClient, "fetchAgentTimeline">;
type TimelineRequest = Parameters<TimelineClient["fetchAgentTimeline"]>[1];
type TimelinePage = Awaited<ReturnType<TimelineClient["fetchAgentTimeline"]>>;

// These daemon timeline errors currently cross the wire as plain strings.
const WHOLE_TURN_LIMIT_ERRORS = new Set([
  "Whole-turn timeline exceeds the row limit.",
  "Whole-turn timeline exceeds the byte limit.",
]);

async function fetchWithBoundedRecovery(
  client: TimelineClient,
  agentId: string,
  request: TimelineRequest,
): Promise<TimelinePage> {
  try {
    return await client.fetchAgentTimeline(agentId, request);
  } catch (error) {
    if (
      request?.projection !== "projected" ||
      request.wholeTurns !== true ||
      request.mergeWindow === true ||
      !request.direction ||
      !(error instanceof Error) ||
      !WHOLE_TURN_LIMIT_ERRORS.has(error.message)
    ) {
      throw error;
    }
    // Do not change the direction or cursor. The normal reducer consumes the
    // returned page and its coverage once, just as for any other history read.
    const limit =
      request.limit && request.limit > 0
        ? Math.min(request.limit, TIMELINE_FETCH_PAGE_SIZE)
        : TIMELINE_FETCH_PAGE_SIZE;
    const page = await client.fetchAgentTimeline(agentId, {
      ...request,
      limit,
      requestId: undefined,
      wholeTurns: false,
    });
    console.warn("[Timeline] Whole-turn limit reached; loaded a bounded history page.", {
      direction: request.direction,
      reason: error.message,
    });
    return page;
  }
}

const inFlightByClient = new WeakMap<object, Map<string, Promise<TimelinePage>>>();

export function fetchAgentTimelineOnce(
  client: TimelineClient,
  agentId: string,
  request: TimelineRequest,
): Promise<TimelinePage> {
  let inFlight = inFlightByClient.get(client);
  if (!inFlight) {
    inFlight = new Map();
    inFlightByClient.set(client, inFlight);
  }

  const key = `${agentId}:${JSON.stringify(request)}`;
  const existing = inFlight.get(key);
  if (existing) return existing;

  const fetch = fetchWithBoundedRecovery(client, agentId, request);
  inFlight.set(key, fetch);
  const clear = () => {
    if (inFlight.get(key) === fetch) inFlight.delete(key);
  };
  void fetch.then(clear, clear);
  return fetch;
}
