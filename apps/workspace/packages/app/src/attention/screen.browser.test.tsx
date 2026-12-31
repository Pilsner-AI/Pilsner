import { act, cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { cdp, page, userEvent } from "vitest/browser";
import type { AgentPermissionRequest } from "@getpaseo/protocol/agent-types";
import type { HostRuntimeSnapshot } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import type { Agent, SessionState, WorkspaceDescriptor } from "@/stores/session-store";
import type { HostProfile } from "@/types/host-connection";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { CoreRegistriesProvider } from "@/core-actions/testing";
import { NeedsYouContent } from "./screen";
import { attentionHostHints } from "./host-labels";

const fixture = vi.hoisted(() => ({
  openAgent: vi.fn(),
  openWorkspace: vi.fn(),
  snapshots: new Map<string, HostRuntimeSnapshot>(),
  hosts: [
    { serverId: "alpha", label: "Alpha workstation" },
    { serverId: "beta", label: "Beta workstation" },
    { serverId: "offline", label: "Offline workstation" },
    { serverId: "revoked", label: "Revoked workstation" },
  ].map((host): HostProfile => ({
    ...host,
    connections: [],
    appearance: { color: "none", badgeDisplay: null },
    lifecycle: {},
    preferredConnectionId: null,
    createdAt: "2026-12-29T00:00:00Z",
    updatedAt: "2026-12-29T00:00:00Z",
  })),
}));

vi.mock("expo-router/react-navigation", () => ({ useIsFocused: () => true }));
vi.mock("@/utils/navigate-to-agent", () => ({ navigateToAgent: fixture.openAgent }));
vi.mock("@/stores/navigation-active-workspace-store", () => ({
  navigateToWorkspace: fixture.openWorkspace,
}));
vi.mock("@/components/headers/menu-header", () => ({
  MenuHeader: ({ title }: { title: string }) => <h1>{title}</h1>,
}));
vi.mock("@/runtime/host-runtime", () => ({
  useHosts: () => fixture.hosts,
  useHostRuntimeSnapshot: (id: string) => fixture.snapshots.get(id) ?? null,
  useHostRuntimeConnectionStatus: (id: string) => fixture.snapshots.get(id)?.connectionStatus,
  getHostRuntimeStore: () => ({
    getHosts: () => fixture.hosts,
    getSnapshot: (id: string) => fixture.snapshots.get(id) ?? null,
    acquireDirectoryDemand: () => () => {},
    refreshActiveLatencies: async () => {},
  }),
}));

const agentId = "local-agent";
const requestId = "local-request";
const initial = useSessionStore.getState().sessions;

function seed(id: string, kind: AgentPermissionRequest["kind"], status: HostRuntimeSnapshot["connectionStatus"], owner: boolean) {
  const client = {
    isConnected: status === "online",
    getLastServerInfoMessage: () => ({ serverId: id, features: { toolPolicyEvaluation: owner } }),
  } as SessionState["client"];
  const key = `${agentId}:${requestId}`;
  const agents = new Map([[agentId, { id: agentId, title: `Agent on ${id}` } as Agent]]);
  fixture.snapshots.set(id, { client, clientGeneration: 1, connectionStatus: status, agentDirectoryStatus: "ready" } as HostRuntimeSnapshot);
  useSessionStore.getState().initializeSession(id, client, 1);
  useSessionStore.setState(({ sessions }) => ({
    sessions: {
      ...sessions,
      [id]: {
        ...sessions[id]!,
        agents,
        pendingPermissions: new Map([[key, {
          key, agentId, request: { id: requestId, provider: "mock", name: "Sensitive command", kind },
        }]]),
      },
    },
  }));
}

afterEach(() => {
  cleanup();
  useSessionStore.setState({ sessions: initial });
  fixture.snapshots.clear();
  fixture.openAgent.mockClear();
  fixture.openWorkspace.mockClear();
});

it("drops delayed workflow reviews on reconnect and keeps workflow reads separate from tool permission", async () => {
  seed("alpha", "tool", "online", true);
  const first = fixture.snapshots.get("alpha")!;
  const request = Promise.withResolvers<unknown>();
  const list = vi.fn().mockReturnValueOnce(request.promise).mockResolvedValueOnce({
    serverId: "alpha", hasMore: false, items: [{
      kind: "swarmApproval", title: "Current approval", runId: "current", subjectId: "graph",
      workspaceId: "workspace", count: 2, since: "2026-12-30T00:00:00Z",
    }],
  });
  Object.assign(first.client!, {
    listWorkflowAttention: list,
    getLastServerInfoMessage: () => ({ serverId: "alpha", workflowAttention: 1, features: { toolPolicyEvaluation: false } }),
  });
  const queryClient = new QueryClient();
  const content = () => <CoreRegistriesProvider>
    <QueryClientProvider client={queryClient}><NeedsYouContent /></QueryClientProvider>
  </CoreRegistriesProvider>;
  const view = render(content());
  expect(list).toHaveBeenCalledOnce();
  fixture.snapshots.set("alpha", { ...first, connectionEpoch: 2 });
  view.rerender(content());
  const group = within(screen.getByTestId("needs-you-group-alpha"));
  const row = await group.findByRole("button", { name: /Awaiting approval \(2\), Current approval/ });
  expect(group.getByText("Agent requests are unavailable on this connection.")).toBeVisible();
  expect(group.queryByText("Agent on alpha")).toBeNull();
  expect(list.mock.calls[0][0].aborted).toBe(true);
  await act(async () => {
    request.resolve({ serverId: "alpha", hasMore: false, items: [{ kind: "experimentReview", title: "Previous session" }] });
    await request.promise;
  });
  expect(row).toBeVisible();
  expect(group.queryByText(/Previous session/)).toBeNull();
  fixture.snapshots.set("alpha", { ...first, connectionEpoch: 3, connectionStatus: "offline" });
  await userEvent.click(row);
  view.rerender(content());
  expect(group.queryByText(/Current approval/)).toBeNull();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(list).toHaveBeenCalledTimes(2);
});

it("shows recent authorized work without approvals and rechecks identity before navigating", async () => {
  seed("alpha", "tool", "online", false);
  const workspaces = new Map<string, WorkspaceDescriptor>();
  for (let i = 1; i <= 8; i++) {
    const id = "w" + i;
    workspaces.set(id, {
      id, name: "Review " + i, status: i === 6 ? "failed" : "done",
      statusEnteredAt: new Date(i * 1000), background: i === 7,
      archivingAt: i === 8 ? "now" : null,
    } as WorkspaceDescriptor);
  }
  useSessionStore.getState().setWorkspaces("alpha", workspaces);
  await page.viewport(320, 780);
  const journey = () => (
    <CoreRegistriesProvider>
      <QueryClientProvider client={new QueryClient()}>
        <NeedsYouContent />
      </QueryClientProvider>
    </CoreRegistriesProvider>
  );
  const view = render(journey());
  const host = within(screen.getByTestId("needs-you-group-alpha"));
  expect(host.queryByText("Agent on alpha")).toBeNull();
  expect(host.getByText("Recent workspaces")).toBeVisible();
  const buttons = host.getAllByRole("button");
  expect(buttons.map((b) => b.textContent)).toEqual([
    "Failed · Review 6", "Done · Review 5", "Done · Review 4", "Done · Review 3", "Done · Review 2",
  ]);
  const first = host.getByRole("button", { name: "Open Review 6, Failed, Alpha workstation" });
  first.focus();
  await userEvent.keyboard("{Enter}");
  expect(fixture.openWorkspace.mock.calls).toEqual([[{ serverId: "alpha", workspaceId: "w6" }]]);
  const old = fixture.snapshots.get("alpha")!;
  fixture.snapshots.set("alpha", { ...old, clientGeneration: 2 });
  await userEvent.click(first);
  expect(fixture.openWorkspace).toHaveBeenCalledOnce();
  view.rerender(journey());
  expect(screen.queryByText("Recent workspaces")).toBeNull();
});

it("opens the authorized host and agent by keyboard, updates across clients, and filters on a phone-sized viewport", async () => {
  seed("alpha", "tool", "online", true);
  seed("beta", "plan", "online", true);
  seed("offline", "tool", "offline", true);
  seed("revoked", "tool", "online", false);
  await page.viewport(1100, 720);
  const queryClient = new QueryClient();
  const journey = () => (
    <CoreRegistriesProvider>
      <QueryClientProvider client={queryClient}>
        <NeedsYouContent />
      </QueryClientProvider>
    </CoreRegistriesProvider>
  );
  const root = render(journey());
  const alpha = within(screen.getByTestId("needs-you-group-alpha"));
  const beta = within(screen.getByTestId("needs-you-group-beta"));
  expect(alpha.getByText("Tool approvals (1)")).toBeVisible();
  expect(beta.getByText("Plan reviews (1)")).toBeVisible();
  expect(screen.getByText("Host offline. Pending requests are hidden.")).toBeVisible();
  expect(screen.getByText("Pending requests are unavailable on this connection.")).toBeVisible();
  expect(screen.queryByText("Agent on revoked")).toBeNull();
  expect(screen.queryByText("Agent on offline")).toBeNull();
  expect(screen.queryByText("Sensitive command")).toBeNull();

  beta.getByRole("button", { name: "Open Agent on beta on Beta workstation" }).focus();
  await userEvent.keyboard("{Enter}");
  expect(fixture.openAgent).toHaveBeenLastCalledWith({ serverId: "beta", agentId });

  act(() => useSessionStore.getState().setPendingPermissions("alpha", new Map()));
  expect(alpha.getByText("Nothing needs your response.")).toBeVisible();
  expect(beta.getByText("Plan reviews (1)")).toBeVisible();

  await page.getByTestId("needs-you-host-filter").click();
  await page.getByTestId("needs-you-host-beta").click();
  expect(screen.queryByTestId("needs-you-group-alpha")).toBeNull();
  expect(screen.queryByTestId("needs-you-group-revoked")).toBeNull();
  await page.viewport(390, 780);
  const name = "Open Agent on beta on Beta workstation";
  const action = page.getByRole("button", { name });
  const bounds = screen.getByRole("button", { name }).getBoundingClientRect();
  const frame = window.frameElement?.getBoundingClientRect();
  const scale = frame ? frame.width / window.innerWidth : 1;
  const x = (frame?.left ?? 0) + (bounds.left + bounds.width / 2) * scale;
  const y = (frame?.top ?? 0) + (bounds.top + bounds.height / 2) * scale;
  const chrome = cdp();
  await chrome.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
  try {
    await chrome.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
    await chrome.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await expect.poll(() => fixture.openAgent.mock.calls.length).toBe(2);
  } finally {
    await chrome.send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  expect(fixture.openAgent).toHaveBeenCalledTimes(2);

  // A press delivered between connection revocation and rerender cannot navigate.
  const old = fixture.snapshots.get("beta")!;
  fixture.snapshots.set("beta", { ...old, connectionStatus: "offline" });
  await action.click();
  expect(fixture.openAgent).toHaveBeenCalledTimes(2);
  root.rerender(journey());
  expect(screen.getByText("Host offline. Pending requests are hidden.")).toBeVisible();
  expect(screen.queryByText("Agent on beta")).toBeNull();
});


it("uses host numbers when saved connections cannot safely distinguish duplicate labels", () => {
  const relay = { id: "relay", type: "relay", relayEndpoint: "relay.example:443", daemonPublicKeyB64: "fixture-key" } as const;
  const hosts = [
    { ...fixture.hosts[0]!, serverId: "one", label: "Shared", connections: [relay] },
    { ...fixture.hosts[0]!, serverId: "two", label: "Shared", connections: [relay] },
    { ...fixture.hosts[0]!, serverId: "three", label: "Shared", connections: [
      { ...relay, relayEndpoint: "user:fixture-secret@relay.example:443" },
    ] },
  ];
  expect([...attentionHostHints(hosts, null, (kind) => kind)]).toEqual([
    ["one", "relay relay.example #1"],
    ["two", "relay relay.example #2"],
    ["three", "relay"],
  ]);
});

it("keeps duplicate labels distinct after filtering at phone width", async () => {
  const alpha = fixture.hosts[0]!;
  const beta = fixture.hosts[1]!;
  const offline = fixture.hosts[2]!;
  const originals = [alpha, beta, offline].map((host) => ({ label: host.label, connections: host.connections }));
  for (const [index, host] of [alpha, beta, offline].entries()) {
    host.label = "Shared host";
    host.connections = [{ id: "direct", type: "directTcp", endpoint: `127.0.0.1:${7878 + index}` }];
  }
  beta.password = "fixture-secret";
  try {
    seed("alpha", "tool", "online", true);
    seed("beta", "plan", "online", false);
    seed("offline", "tool", "offline", true);
    seed("revoked", "tool", "online", false);
    await page.viewport(320, 780);
    render(
      <CoreRegistriesProvider>
        <QueryClientProvider client={new QueryClient()}>
          <NeedsYouContent />
        </QueryClientProvider>
      </CoreRegistriesProvider>,
    );

    const hint = (id: string, port: number) => within(screen.getByTestId(`needs-you-group-${id}`))
      .getByRole("heading", { name: `Shared host, Direct 127.0.0.1:${port}` });
    expect(hint("alpha", 7878)).toBeVisible();
    expect(hint("beta", 7879)).toBeVisible();
    expect(hint("offline", 7880)).toBeVisible();
    expect(screen.getByRole("heading", { name: "Revoked workstation" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Open Agent on alpha on Shared host, Direct 127.0.0.1:7878" })).toBeVisible();

    await page.viewport(1100, 780);
    await page.getByTestId("needs-you-host-filter").click();
    await page.getByTestId("needs-you-host-beta").click();
    await page.viewport(320, 780);
    const filter = screen.getByRole("button", { name: "Filter: Shared host, Direct 127.0.0.1:7879" });
    expect(within(filter).getByText("Direct 127.0.0.1:7879")).toBeVisible();
    expect(screen.getByText("Pending requests are unavailable on this connection.")).toBeVisible();
    expect(screen.queryByText("Agent on beta")).toBeNull();
    expect(screen.queryByText("fixture-secret")).toBeNull();

    await page.viewport(1100, 780);
    await page.getByTestId("needs-you-host-filter").click();
    await page.getByTestId("needs-you-host-offline").click();
    await page.viewport(320, 780);
    expect(screen.getByRole("button", { name: "Filter: Shared host, Direct 127.0.0.1:7880" })).toBeVisible();
    expect(hint("offline", 7880)).toBeVisible();
    expect(screen.getByText("Host offline. Pending requests are hidden.")).toBeVisible();
  } finally {
    [alpha, beta, offline].forEach((host, i) => Object.assign(host, originals[i]));
    delete beta.password;
  }
});
