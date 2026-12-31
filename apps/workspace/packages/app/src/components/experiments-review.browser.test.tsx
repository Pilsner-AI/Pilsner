import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ExperimentSnapshot } from "@getpaseo/protocol/experiment";
import { afterEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { ExperimentsPanel } from "./experiments-panel";

const fixture = vi.hoisted(() => ({
  epoch: 1,
  storage: { getItem: vi.fn(), setItem: vi.fn(), removeItem: vi.fn() },
  client: {
    getLastServerInfoMessage: () => ({ serverId: "original", experimentLaunchReceipts: 1 }),
    fetchWorkspace: vi.fn(),
    inspectExperimentRun: vi.fn(),
    listExperiments: vi.fn(),
    decideExperiment: vi.fn(),
  },
}));

vi.mock("@react-native-async-storage/async-storage", () => ({ default: fixture.storage }));
vi.mock("@/runtime/host-runtime", () => ({
  isHostRuntimeConnected: () => true,
  useHostRuntimeSnapshot: (id: string) => ({
    client: id === "original" ? fixture.client : null, connectionEpoch: fixture.epoch,
  }),
  useHosts: () => [{ serverId: "original", label: "Original host" }, { serverId: "other", label: "Other host" }],
}));

afterEach(() => {
  cleanup();
  fixture.epoch = 1;
  vi.resetAllMocks();
});

function measurement(status: "paused" | "discarded" = "paused"): ExperimentSnapshot {
  const run = { id: "exact-run", experimentId: "subject", status, revision: 2, baselineCommit: "baseline",
    spentSeconds: 1, spentCents: 0, attemptCount: 1, createdAt: "2026-12-30T00:00:00Z" };
  return {
    definition: { id: "subject", workspaceId: "workspace", title: "Exact measurement", ownerId: "local-owner",
      objective: "Improve score", hypothesis: "", baselineCommit: run.baselineCommit, targetHostId: "original",
      topology: "local", allowedPaths: ["src"], allowedCommands: ["check"], providerAllowlist: [],
      budget: { wallClockSeconds: 60, providerBudgetCents: 0, computeSeconds: 60, maxAttempts: 2, maxArtifactBytes: 1024 },
      evaluator: { command: "check", version: "v1", metricName: "score", direction: "higherIsBetter", protectedPaths: [] },
      createdAt: run.createdAt, updatedAt: run.createdAt },
    inspectedRunId: run.id,
    // A newer finished run does not displace the exact run waiting for a decision.
    runs: [{ ...run, id: "other-run", status: "kept" }, run],
    attempts: [{ id: "attempt", runId: run.id, attempt: 1, status: "measured",
      candidateRevision: "a".repeat(40), metricValue: "4" }],
    metrics: [{ id: "metric", runId: run.id, attemptId: "attempt", name: "score", direction: "higherIsBetter",
      value: "4", evaluatorVersion: "v1", createdAt: run.createdAt }],
    artifacts: [],
  };
}

function open() {
  fixture.client.fetchWorkspace.mockResolvedValue({ id: "workspace", name: "Workspace" });
  const query = new QueryClient();
  const panel = () => <QueryClientProvider client={query}>
    <ExperimentsPanel serverId="original" workspaceId="workspace" visible onClose={() => {}}
      reviewTarget={{ subjectId: "subject", runId: "exact-run" }} />
  </QueryClientProvider>;
  const view = render(panel());
  return () => view.rerender(panel());
}

it("opens only the exact measurement and uses the existing decision with a reason", async () => {
  await page.viewport(390, 820);
  fixture.client.inspectExperimentRun.mockResolvedValue(measurement());
  fixture.client.decideExperiment.mockImplementation(async (request) => {
    fixture.client.inspectExperimentRun.mockResolvedValue(measurement("discarded"));
    return { applied: true, decision: request };
  });
  open();
  const discard = await screen.findByRole("button", { name: "Discard result" });
  expect(discard).toBeDisabled();
  expect(discard.getBoundingClientRect().bottom).toBeLessThan(820);
  expect(screen.getByText("Run receipt: exact-run")).toBeVisible();
  expect(screen.queryByText("Run receipt: other-run")).toBeNull();
  for (const name of ["Other host", "Create experiment", "Launch", "Schedule experiment", "Emergency stop"]) {
    expect(screen.queryByRole("button", { name })).toBeNull();
  }

  fireEvent.change(screen.getByRole("textbox", { name: "Review reason" }), { target: { value: "Reject fixture" } });
  expect(discard).toBeEnabled();
  fireEvent.click(discard);
  await waitFor(() => expect(fixture.client.decideExperiment).toHaveBeenCalledExactlyOnceWith(
    expect.objectContaining({ runId: "exact-run", decision: "discard", reason: "Reject fixture" }),
  ));
  expect(await screen.findByText("Measurement discarded")).toBeVisible();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.queryByRole("button", { name: "Discard result" })).toBeNull();
  expect(fixture.client.inspectExperimentRun.mock.calls.every(
    ([subject, run]) => subject === "subject" && run === "exact-run",
  )).toBe(true);
  expect(fixture.client.listExperiments).not.toHaveBeenCalled();
  expect(fixture.storage.getItem).not.toHaveBeenCalled();
  expect(fixture.storage.setItem).not.toHaveBeenCalled();
  expect(fixture.storage.removeItem).not.toHaveBeenCalled();
});

it("rejects a changed measurement before sending a decision", async () => {
  fixture.client.inspectExperimentRun.mockResolvedValueOnce(measurement()).mockResolvedValue(measurement("discarded"));
  open();
  fireEvent.change(await screen.findByRole("textbox", { name: "Review reason" }), { target: { value: "Review" } });
  fireEvent.click(screen.getByRole("button", { name: "Keep result" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("This measurement is no longer available for review.");
  expect(fixture.client.decideExperiment).not.toHaveBeenCalled();
});

it("does not restore a delayed review after reconnecting to a newer session", async () => {
  let resolveOld!: (snapshot: ExperimentSnapshot) => void;
  fixture.client.inspectExperimentRun
    .mockReturnValueOnce(new Promise<ExperimentSnapshot>((resolve) => { resolveOld = resolve; }))
    .mockResolvedValue({ ...measurement(), inspectedRunId: "other-run" });
  const refresh = open();
  await waitFor(() => expect(fixture.client.inspectExperimentRun).toHaveBeenCalledTimes(1));
  fixture.epoch++;
  refresh();
  await screen.findByRole("alert");
  await act(async () => { resolveOld(measurement()); });
  expect(screen.queryByText("Run receipt: exact-run")).toBeNull();
  expect(screen.queryByRole("button", { name: "Keep result" })).toBeNull();
});
