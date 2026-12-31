import React from "react";
import type { HubExperimentScheduleStatus } from "@getpaseo/protocol/schedule/rpc-schemas";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { ExperimentHubPickup } from "./experiment-hub-pickup";

const schedule = {
  id: "sch_fixture", name: "Research baseline", prompt: "", status: "active",
  title: "Research baseline", maxRuns: 3, cadence: { type: "every", everyMs: 60_000 },
  target: { type: "experiment", targetHostId: "owning-host", workspaceId: "research-workspace", experimentId: "experiment-a" },
  createdAt: "2026-12-30T00:00:00Z", updatedAt: "2026-12-30T00:00:00Z",
  expiresAt: "2126-12-31T00:00:00Z", nextRunAt: null, lastRunAt: null, pausedAt: null,
} as const;
const receipt = (changes: Partial<HubExperimentScheduleStatus> = {}): HubExperimentScheduleStatus => ({
  requestId: "review-1", scheduleId: schedule.id, workspaceId: schedule.target.workspaceId,
  experimentId: schedule.target.experimentId, targetHostId: schedule.target.targetHostId,
  workerId: "worker-a", hubOrigin: "https://hub.example.test", enabled: false, health: "disabled",
  reviewExpiresAt: Math.floor(Date.now() / 1000) + 30, ...changes,
});
const button = (name: string) => page.getByRole("button", { name, exact: true });
const refresh = () => button("Refresh Hub status").click();
const beginEnable = () => button("Review enable pickup").click();
beforeEach(async () => { vi.stubGlobal("React", React); await page.viewport(390, 844); });
afterEach(cleanup);

it("reviews and changes only the exact schedule, then requires a new review to disable", async () => {
  const client = {
    getHubExperimentSchedule: vi.fn(async () => receipt()).mockResolvedValueOnce(receipt())
      .mockResolvedValueOnce(receipt({ requestId: "review-2", enabled: true, health: "ready", lastRunId: "hub-run-a" })),
    setHubExperimentSchedule: vi.fn(async ({ enabled }: { enabled: boolean }) =>
      receipt({ enabled, health: enabled ? "starting" : "disabled" })),
  };
  render(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={client} connected />);
  expect(client.getHubExperimentSchedule).not.toHaveBeenCalled();
  expect(client.setHubExperimentSchedule).not.toHaveBeenCalled();
  await refresh();
  await beginEnable();
  await button("Show target IDs").click();
  for (const value of ["Worker: worker-a", "Hub: https://hub.example.test", "Schedule: sch_fixture",
    "Workspace: research-workspace", "Experiment: experiment-a", "Target host: owning-host"]) {
    await expect.element(page.getByText(value, { exact: true })).toBeVisible();
  }
  expect(client.setHubExperimentSchedule).not.toHaveBeenCalled();
  await button("Cancel change").click();
  expect(client.setHubExperimentSchedule).not.toHaveBeenCalled();
  await beginEnable();
  await expect.element(button("Show target IDs")).toHaveAttribute("aria-expanded", "false");
  await button("Enable Hub pickup").click();
  expect(client.setHubExperimentSchedule).toHaveBeenCalledExactlyOnceWith({ scheduleId: "sch_fixture", enabled: true, reviewedRequestId: "review-1" });
  await expect.element(page.getByText("Connector: Starting")).toBeVisible();
  await expect.element(button("Review disable pickup")).not.toBeInTheDocument();
  await refresh();
  await expect.element(page.getByText("Connector: Listening for Hub requests")).toBeVisible();
  await expect.element(page.getByText("Last Hub run: hub-run-a")).toBeVisible();
  await button("Review disable pickup").click();
  await button("Disable Hub pickup").click();
  expect(client.setHubExperimentSchedule).toHaveBeenLastCalledWith({ scheduleId: "sch_fixture", enabled: false, reviewedRequestId: "review-2" });
  await expect.element(page.getByText("Hub pickup disabled for this saved schedule.")).toBeVisible();
});

it("fails closed when offline, unsupported, on another host, or reconnecting", async () => {
  let resolveRead!: (value: HubExperimentScheduleStatus) => void;
  const client = {
    getHubExperimentSchedule: vi.fn(() => new Promise<HubExperimentScheduleStatus>((resolve) => { resolveRead = resolve; })),
    setHubExperimentSchedule: vi.fn(),
  };
  const { rerender } = render(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={null} connected={false} />);
  await expect.element(page.getByText(/Reconnect to the schedule host/)).toBeVisible();
  rerender(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={null} connected />);
  await expect.element(page.getByText(/unavailable on this connection/)).toBeVisible();
  rerender(<ExperimentHubPickup schedule={schedule} serverId="another-host" client={client} connected />);
  await expect.element(page.getByText(/Open this schedule on its target host/)).toBeVisible();
  expect(client.getHubExperimentSchedule).not.toHaveBeenCalled();
  rerender(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={client} connected connectionEpoch={1} />);
  await refresh();
  rerender(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={client} connected connectionEpoch={2} />);
  resolveRead(receipt());
  await expect.element(button("Refresh Hub status")).toBeEnabled();
  await expect.element(button("Review enable pickup")).not.toBeInTheDocument();
  expect(client.setHubExperimentSchedule).not.toHaveBeenCalled();
});

it("discards expired reviews and does not retry or claim success when the receipt is lost or mismatched", async () => {
  const client = {
    getHubExperimentSchedule: vi.fn(async () => receipt()).mockResolvedValueOnce(receipt({ reviewExpiresAt: 1 })),
    setHubExperimentSchedule: vi.fn(async () => receipt({ enabled: true, workerId: "another-worker" })),
  };
  render(<ExperimentHubPickup schedule={schedule} serverId="owning-host" client={client} connected />);
  await refresh();
  await expect.element(page.getByText(/The review expired/)).toBeVisible();
  await expect.element(button("Review enable pickup")).not.toBeInTheDocument();
  await refresh();
  await beginEnable();
  await button("Enable Hub pickup").click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("The host did not confirm the change. Refresh Hub status before trying again.");
  await expect.element(page.getByText("Pickup enabled", { exact: true })).not.toBeInTheDocument();
  await expect.element(button("Review enable pickup")).not.toBeInTheDocument();
  expect(client.setHubExperimentSchedule).toHaveBeenCalledOnce();
});

it("offers explicit paired pickup only for a supported one-use schedule and resets the choice", async () => {
  const client = {
    getHubExperimentSchedule: vi.fn(async () => receipt()),
    setHubExperimentSchedule: vi.fn(async ({ enabled, allowPairedTransfers }: { enabled: boolean; allowPairedTransfers?: true }) =>
      receipt({ enabled, health: "starting", allowPairedTransfers })),
  };
  const panel = (maxRuns: number, pairedHubSupported: boolean) => <ExperimentHubPickup
    schedule={{ ...schedule, maxRuns }} serverId="owning-host" client={client} connected pairedHubSupported={pairedHubSupported} />;
  const { rerender } = render(panel(1, false));
  const optIn = page.getByRole("checkbox", { name: "Allow paired Hub transfers" });
  await refresh();
  await beginEnable();
  await expect.element(optIn).not.toBeInTheDocument();
  rerender(panel(2, true));
  await refresh();
  await beginEnable();
  await expect.element(optIn).not.toBeInTheDocument();
  rerender(panel(1, true));
  await refresh();
  await beginEnable();
  await expect.element(optIn).not.toBeChecked();
  await optIn.click();
  await button("Cancel change").click();
  await beginEnable();
  await expect.element(optIn).not.toBeChecked();
  expect(client.setHubExperimentSchedule).not.toHaveBeenCalled();
  await optIn.click();
  await button("Enable Hub pickup").click();
  expect(client.setHubExperimentSchedule).toHaveBeenCalledExactlyOnceWith({
    scheduleId: schedule.id, enabled: true, reviewedRequestId: "review-1", allowPairedTransfers: true,
  });
  await expect.element(page.getByText(/Paired Hub transfers allowed for this one-use schedule/)).toBeVisible();
});
