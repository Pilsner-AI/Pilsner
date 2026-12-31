import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import type { DaemonClient } from "@getpaseo/client";
import { ExperimentsPanel, ResearchPlacementOffer } from "./experiments-panel";

const state = vi.hoisted(() => ({
  registered: true,
  connected: true,
  launchSupported: true,
  epoch: 1,
  target: {
    getLastServerInfoMessage: () => ({ serverId: "worker", experimentLaunchReceipts: 1 }),
    fetchWorkspaces: vi.fn(),
    fetchWorkspace: vi.fn(),
    listExperiments: vi.fn(async () => ({ experiments: [] })),
  },
  home: {
    getLastServerInfoMessage: () => ({
      serverId: "origin", ...(state.launchSupported ? { experimentLaunchReceipts: 1 } : {}),
    }),
    listExperiments: vi.fn(async () => ({ experiments: [] })),
    createExperiment: vi.fn(),
  },
}));

vi.mock("@/runtime/host-runtime", () => ({
  isHostRuntimeConnected: () => state.connected,
  useHostRuntimeSnapshot: (hostId: string) => ({
    client: hostId === "worker" ? state.target : state.home, connectionEpoch: state.epoch,
  }),
  useHosts: () => [{ serverId: "origin", label: "Origin" },
    ...(state.registered ? [{ serverId: "worker", label: "Build host" }] : [])],
}));

afterEach(() => {
  cleanup();
  state.registered = true;
  state.connected = true;
  state.launchSupported = true;
  state.epoch = 1;
  vi.clearAllMocks();
});

function directory(ids: string[], nextCursor: string | null = null) {
  return {
    entries: ids.map((id) => ({ id, name: id })),
    pageInfo: { hasMore: nextCursor !== null, nextCursor, prevCursor: null },
  };
}

const button = (name: string) => screen.findByRole("button", { name });

it("distinguishes an older connected host, a disconnect, and a host that denies Research", async () => {
  state.launchSupported = false;
  const panel = () => <ExperimentsPanel serverId="origin" workspaceId="access-states" visible onClose={() => {}} />;
  const view = render(panel());
  const unsupported = "This host does not support verified experiment launches.";
  const disconnected = "Reconnect to the selected host to manage its experiments.";
  const denied = "Research is unavailable on this connection. Ask the workspace owner to grant access.";
  expect(await screen.findByText(unsupported)).toBeVisible();
  expect(screen.queryByText(/Reconnect to/)).toBeNull();
  expect(state.home.listExperiments).not.toHaveBeenCalled();

  state.connected = false;
  state.epoch++;
  view.rerender(panel());
  expect(await screen.findByText(disconnected)).toBeVisible();
  expect(screen.queryByText(unsupported)).toBeNull();
  expect(screen.getAllByText(/Reconnect to/)).toHaveLength(1);
  expect(state.home.listExperiments).not.toHaveBeenCalled();

  state.connected = true;
  state.launchSupported = true;
  state.epoch++;
  state.home.listExperiments.mockRejectedValueOnce(new Error("Workspace grant required"));
  view.rerender(panel());
  expect(await screen.findByText(denied)).toBeVisible();
  expect(screen.queryByText(/Reconnect to/)).toBeNull();
  expect(screen.queryByText(unsupported)).toBeNull();
  expect(screen.queryByRole("button", { name: "Create experiment" })).toBeNull();
  expect(state.home.listExperiments).toHaveBeenCalledExactlyOnceWith("access-states");

  state.connected = false;
  state.epoch++;
  view.rerender(panel());
  expect(await screen.findByText(disconnected)).toBeVisible();
  expect(screen.queryByText(denied)).toBeNull();
  expect(screen.queryByText("Workspace grant required")).toBeNull();
});

it.each([390, 1440])("reloads the owner offer list after reconnect and revokes without launching at %i px", async (width) => {
  await page.viewport(width, 820);
  const list = vi.fn(async () => [{ binding: "a".repeat(64), sourceHostId: "source", deviceId: "paired-device",
    expiresMs: Date.now() + 60000, admitted: true }]);
  const launch = vi.fn();
  const revoke = vi.fn(async () => { list.mockResolvedValue([]); });
  const definition = { id: "experiment", workspaceId: "workspace" };
  const client = () => ({ listOwnedResearchOffers: list, manageResearchOffer: revoke, controlExperiment: launch }) as unknown as DaemonClient;
  const view = render(<ResearchPlacementOffer key="first" client={client()} definition={definition} disabled={false} />);
  fireEvent.click(await button("Manage paired Research offers"));
  expect(await screen.findByText("Admitted; the result can still be blocked.")).toBeVisible();
  view.rerender(<ResearchPlacementOffer key="reconnected" client={client()} definition={definition} disabled={false} />);
  fireEvent.click(await button("Manage paired Research offers"));
  fireEvent.click(await button("Revoke offer 1 for source"));
  expect(await screen.findByText("No current offers for this experiment.")).toBeVisible();
  expect(list.mock.calls).toEqual([["workspace", "experiment"], ["workspace", "experiment"], ["workspace", "experiment"]]);
  expect(revoke).toHaveBeenCalledExactlyOnceWith({ action: "revoke", binding: "a".repeat(64), workspaceId: "workspace", experimentId: "experiment" });
  expect(launch).not.toHaveBeenCalled();
});

async function start(workspaceId: string) {
  const query = new QueryClient();
  const panel = () => <QueryClientProvider client={query}>
    <ExperimentsPanel serverId="origin" workspaceId={workspaceId} visible onClose={() => {}} />
  </QueryClientProvider>;
  const view = render(panel());
  fireEvent.click(await button("Build host"));
  return () => view.rerender(panel());
}

it("can retry the second page, ignores duplicate IDs, and opens only the reviewed workspace", async () => {
  await page.viewport(390, 820);
  state.target.fetchWorkspaces
    .mockResolvedValueOnce(directory(["First"], "next"))
    .mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce(directory(["First", "Last"]));
  state.target.fetchWorkspace.mockResolvedValueOnce({ id: "Last", name: "Last" });
  await start("pagination");
  fireEvent.click(await button("Load more workspaces"));
  expect(await screen.findByRole("alert")).toHaveTextContent("Could not load destination workspaces.");
  fireEvent.click(await button("Retry workspace list"));
  fireEvent.click(await button("Last"));
  expect(await button("Create experiment")).toBeEnabled();
  expect(screen.getAllByRole("button", { name: "First" })).toHaveLength(1);
  expect(state.target.fetchWorkspaces.mock.calls.slice(1)).toEqual([
    [{ page: { limit: 100, cursor: "next" } }], [{ page: { limit: 100, cursor: "next" } }],
  ]);
  expect(state.target.listExperiments.mock.calls).toEqual([["Last"]]);
  expect(state.home.createExperiment).not.toHaveBeenCalled();
});

it("discards old pages after a reconnect and cannot use a removed host's cached client", async () => {
  let resolveOld!: (page: ReturnType<typeof directory>) => void;
  const oldPage = new Promise<ReturnType<typeof directory>>((resolve) => { resolveOld = resolve; });
  state.target.fetchWorkspaces
    .mockResolvedValueOnce(directory(["Before"], "cursor"))
    .mockReturnValueOnce(oldPage)
    .mockResolvedValueOnce(directory(["After"], "again"))
    .mockResolvedValueOnce(directory(["Duplicate"], "again"));
  const refresh = await start("reconnect");
  fireEvent.click(await button("Load more workspaces"));
  await waitFor(() => expect(state.target.fetchWorkspaces).toHaveBeenCalledTimes(2));
  state.epoch++;
  refresh();
  expect(await button("After")).toBeEnabled();
  resolveOld(directory(["Late"]));
  fireEvent.click(await button("Load more workspaces"));
  expect(await button("Retry workspace list")).toBeEnabled();
  for (const name of ["Before", "Late", "Duplicate"]) {
    expect(screen.queryByRole("button", { name })).toBeNull();
  }
  state.target.fetchWorkspace.mockResolvedValueOnce({ id: "After", name: "After" });
  fireEvent.click(await button("After"));
  await button("Create experiment");
  state.registered = false;
  refresh();
  await screen.findByText(/selected host is no longer in your connections/);
  expect(screen.queryByRole("button", { name: "After" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Create experiment" })).toBeNull();
  expect(state.home.createExperiment).not.toHaveBeenCalled();
});
