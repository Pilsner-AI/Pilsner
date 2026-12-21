import { i18n } from "@/i18n/i18next";
import { formatTimeOfDay, localCalendarDaysBetween } from "@/utils/time";
import type { AggregatedSchedule } from "./aggregated-schedules";

const PILSNER_AGENT_ID =
  /^agt_([0-9a-f]{8})([0-9a-f]{4})([0-9a-f]{4})([0-9a-f]{4})([0-9a-f]{12})$/i;
const SCHEDULE_AGENT_GUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

/** Wire schedule targets use GUIDs; the Pilsner agent view uses agt_ IDs. */
export function heartbeatAgentIdKey(id: string): string {
  if (id.length !== 36) return id;
  const parts = id.startsWith("agt_") && PILSNER_AGENT_ID.exec(id);
  if (parts) return parts.slice(1).join("-").toLowerCase();
  return SCHEDULE_AGENT_GUID.test(id) ? id.toLowerCase() : id;
}

/**
 * An agent's heartbeats: the schedules that send it prompts. They are part of how the agent is set
 * up, not work it is doing, so between runs the agent is idle and can be talked to.
 */
export function selectAgentHeartbeats(
  schedules: readonly AggregatedSchedule[],
  target: { serverId: string; agentId: string },
): AggregatedSchedule[] {
  const agent = heartbeatAgentIdKey(target.agentId);
  return schedules
    .filter(
      (schedule) =>
        schedule.serverId === target.serverId &&
        schedule.target.type === "agent" &&
        heartbeatAgentIdKey(schedule.target.agentId) === agent &&
        schedule.status !== "completed",
    )
    .sort(compareByNextRun);
}

function compareByNextRun(left: AggregatedSchedule, right: AggregatedSchedule): number {
  const leftNext = nextRunTime(left);
  const rightNext = nextRunTime(right);
  if (leftNext !== rightNext) return leftNext - rightNext;
  return left.createdAt.localeCompare(right.createdAt);
}

function nextRunTime(schedule: AggregatedSchedule): number {
  if (schedule.status !== "active" || !schedule.nextRunAt) return Number.POSITIVE_INFINITY;
  const time = Date.parse(schedule.nextRunAt);
  return Number.isNaN(time) ? Number.POSITIVE_INFINITY : time;
}

export interface AgentHeartbeatsSummary {
  count: number;
  /** Every heartbeat is paused. */
  paused: boolean;
  /** The soonest run among active heartbeats, when the host has named one. */
  nextRunAt: string | null;
}

/** Expects heartbeats from {@link selectAgentHeartbeats}, which puts the soonest run first. */
export function summarizeAgentHeartbeats(
  heartbeats: readonly AggregatedSchedule[],
): AgentHeartbeatsSummary {
  const soonest = heartbeats.find((heartbeat) => Number.isFinite(nextRunTime(heartbeat)));
  return {
    count: heartbeats.length,
    paused: heartbeats.every((heartbeat) => heartbeat.status === "paused"),
    nextRunAt: soonest?.nextRunAt ?? null,
  };
}

/**
 * When a heartbeat runs next: "8:00 AM" later today, "Wed 8:00 AM" within the week,
 * "14 Dec, 8:00 AM" after that. Names follow the app language; the clock follows the device's
 * 12/24h preference.
 */
export function formatHeartbeatRunTime(date: Date, now: Date = new Date()): string {
  const time = formatTimeOfDay(date);
  const daysAhead = localCalendarDaysBetween(now, date);
  if (daysAhead <= 0) return time;
  const locale = i18n.resolvedLanguage;
  if (daysAhead < 7) {
    return `${date.toLocaleDateString(locale, { weekday: "short" })} ${time}`;
  }
  const day = date.toLocaleDateString(locale, { day: "numeric", month: "short" });
  return `${day}, ${time}`;
}
