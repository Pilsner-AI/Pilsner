import React from "react";
import { cleanup, render } from "@testing-library/react";
import type { HubSwarmScheduleStatus } from "@getpaseo/protocol/schedule/rpc-schemas";
import type { ScheduleSummary, SwarmScheduleTarget } from "@getpaseo/protocol/schedule/types";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { copyToClipboard } from "@/utils/copy-to-clipboard";
import { SwarmHubPickup } from "./swarm-hub-pickup";

vi.mock("@/utils/copy-to-clipboard", () => ({ copyToClipboard: vi.fn().mockResolvedValue(undefined) }));
beforeEach(() => vi.stubGlobal("React", React));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

const button = (name: string) => page.getByRole("button", { name, exact: true });
const field = (name: string) => page.getByRole("textbox", { name, exact: true });

function fixture() {
  const expiresAt = new Date(Date.now() + 3_600_000).toISOString();
  const target: SwarmScheduleTarget = { type: "swarm", targetHostId: "host", workspaceId: "workspace",
    swarmId: "swarm", policyRevision: 6, definitionDigest: "d".repeat(64) };
  const schedule: ScheduleSummary & { target: SwarmScheduleTarget } = {
    id: "schedule", name: "Release check", target, prompt: "", status: "active",
    cadence: { type: "every", everyMs: 3_600_000 }, createdAt: "now", updatedAt: "now",
    nextRunAt: null, lastRunAt: null, pausedAt: null, maxRuns: 3, expiresAt,
  };
  const status: HubSwarmScheduleStatus = {
    requestId: "review", scheduleId: "schedule", workerId: "worker", hubOrigin: "http://127.0.0.1:3580",
    targetHostId: target.targetHostId, workspaceId: target.workspaceId, swarmId: target.swarmId,
    definitionDigest: target.definitionDigest, policyRevision: target.policyRevision,
    maxRuns: 3, runCount: 1, enabled: false, runnable: true, expiresAt, health: "disabled",
    reviewExpiresAt: Math.ceil(Date.now() / 1000) + 120,
  };
  return { schedule, status };
}

it("copies the scoped address and requires exact consent before enabling or disabling pickup", async () => {
  await page.viewport(390, 844);
  const { schedule, status } = fixture();
  const enabled = { ...status, enabled: true, health: "ready" as const, trigger: "release-check", revision: 7 };
  const client = {
    getHubSwarmSchedule: vi.fn().mockResolvedValueOnce(status).mockResolvedValueOnce({ ...enabled, requestId: "review-disable" }),
    setHubSwarmSchedule: vi.fn().mockResolvedValueOnce(enabled).mockResolvedValueOnce(status),
  };
  render(<SwarmHubPickup schedule={schedule} client={client} connectionEpoch={1} />);

  await button("Refresh Hub status").click();
  await expect.element(page.getByText("Runs used: 1 of 3")).toBeVisible();
  await button("Copy Swarm Hub target").click();
  expect(copyToClipboard).toHaveBeenCalledOnce();
  const [address] = vi.mocked(copyToClipboard).mock.calls[0];
  expect(address.startsWith("pilsner-swarm-v1:")).toBe(true);
  expect(JSON.parse(address.slice("pilsner-swarm-v1:".length))).toEqual({
    hubOrigin: status.hubOrigin, workerId: status.workerId, scheduleId: status.scheduleId, workspaceId: status.workspaceId,
    swarmId: status.swarmId, targetHostId: status.targetHostId, definitionDigest: status.definitionDigest, policyRevision: status.policyRevision,
  });

  await button("Review enable pickup").click();
  const enable = button("Enable Hub Swarm pickup");
  await expect.element(enable).toBeDisabled();
  await field("Exact Hub trigger name").fill("release-check");
  await field("Exact Hub trigger revision").fill("7");
  await enable.click();
  expect(client.setHubSwarmSchedule).toHaveBeenLastCalledWith({
    scheduleId: schedule.id, reviewedRequestId: "review", enabled: true, trigger: "release-check", revision: 7,
  });

  await button("Refresh Hub status").click();
  await button("Review disable pickup").click();
  await expect.element(page.getByText("Trigger name: release-check")).toBeVisible();
  const disable = button("Disable Hub Swarm pickup");
  await field("Exact Hub trigger name").fill("release-check");
  await field("Exact Hub trigger revision").fill("8");
  await expect.element(disable).toBeDisabled();
  await field("Exact Hub trigger revision").fill("7");
  await disable.click();
  expect(client.setHubSwarmSchedule).toHaveBeenLastCalledWith({
    scheduleId: schedule.id, reviewedRequestId: "review-disable", enabled: false, trigger: "release-check", revision: 7,
  });
});

it("drops a pending review when the same host reconnects", async () => {
  const { schedule, status } = fixture();
  let complete!: (status: HubSwarmScheduleStatus) => void;
  const client = {
    getHubSwarmSchedule: vi.fn(() => new Promise<HubSwarmScheduleStatus>((resolve) => { complete = resolve; })),
    setHubSwarmSchedule: vi.fn(),
  };
  const { rerender } = render(<SwarmHubPickup schedule={schedule} client={client} connectionEpoch={1} />);
  await button("Refresh Hub status").click();
  expect(client.getHubSwarmSchedule).toHaveBeenCalledOnce();
  rerender(<SwarmHubPickup schedule={schedule} client={client} connectionEpoch={2} />);
  complete(status);
  await expect.element(button("Refresh Hub status")).toBeEnabled();
  await expect.element(button("Review enable pickup")).not.toBeInTheDocument();
  expect(client.setHubSwarmSchedule).not.toHaveBeenCalled();
});
