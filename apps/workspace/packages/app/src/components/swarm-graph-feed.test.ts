import { expect, it, vi } from "vitest";
import type { SessionOutboundMessage } from "@getpaseo/protocol/messages";
import { startSwarmGraphFeed, type GraphState } from "./swarm-graph-feed";

type Client = Parameters<typeof startSwarmGraphFeed>[0];

const data = (id: string, runId = "run") => ({
  id, workspaceId: "workspace", runId, senderId: "sender", recipientId: "recipient",
  body: id, idempotencyKey: id, createdAt: "now",
});
const scope = { workspaceId: "workspace", runId: "run" };

function fixture() {
  let connected = true;
  let receive: (value: SessionOutboundMessage) => void = () => {};
  let status: Parameters<Client["subscribeConnectionStatus"]>[0] = () => {};
  const subscriptions = vi.fn<Client["subscribeAgentGraph"]>();
  const releases = vi.fn<Client["releaseAgentGraphSubscription"]>().mockResolvedValue(undefined);
  const client = {
    get isConnected() { return connected; },
    getLastServerInfoMessage: () => ({
      status: "server_info", serverId: "server", hostname: "host", version: "0.2.0",
      features: { workspaceAgentGraphLive: true },
    }),
    subscribeConnectionStatus(listener) {
      status = listener;
      status({ status: "connected" });
      return () => { status = () => {}; };
    },
    subscribeRawMessages(listener) {
      receive = listener;
      return () => { receive = () => {}; };
    },
    subscribeAgentGraph: subscriptions,
    releaseAgentGraphSubscription: releases,
    listAgentGraphMessages: vi.fn(),
  } satisfies Client;
  return {
    client, subscriptions, releases,
    setConnected(next: boolean) {
      connected = next;
      status({ status: next ? "connected" : "disconnected" });
    },
    receive(message: SessionOutboundMessage) { receive(message); },
  };
}

it("filters updates, resumes at the last seen cursor and releases the socket subscription", async () => {
  const fake = fixture();
  fake.subscriptions.mockResolvedValueOnce({
    requestId: "req", subscriptionId: "first", workspaceId: "workspace",
    cursor: "g1:1", messages: [data("one")],
  }).mockResolvedValueOnce({
    requestId: "req", subscriptionId: "second", workspaceId: "workspace",
    cursor: "g1:3", messages: [data("three")],
  });
  let state: GraphState | undefined;
  const live = startSwarmGraphFeed(fake.client, scope, (next) => { state = next; });
  await vi.waitFor(() => expect(state?.messages.map(({ id }) => id)).toEqual(["one"]));
  fake.receive({ type: "workspace.agent_graph.update", payload: {
    workspaceId: "workspace", subscriptionId: "first", cursor: "g1:9", message: data("foreign", "other"),
  } });
  fake.receive({ type: "workspace.agent_graph.update", payload: {
    workspaceId: "workspace", subscriptionId: "first", cursor: "g1:2", message: data("two"),
  } });
  expect(state?.messages.map(({ id }) => id)).toEqual(["one", "two"]);
  fake.setConnected(false);
  expect(state).toEqual({ status: "offline", messages: [] });
  fake.setConnected(true);
  await vi.waitFor(() => expect(state?.messages.map(({ id }) => id)).toEqual(["one", "two", "three"]));
  expect(fake.subscriptions).toHaveBeenLastCalledWith({ ...scope, after: "g1:2", limit: 50 });
  live.stop();
  expect(fake.releases).toHaveBeenCalledExactlyOnceWith("second");
});

it("clears revoked data and releases subscriptions that finish after disposal", async () => {
  const fake = fixture();
  fake.subscriptions.mockResolvedValueOnce({
    requestId: "req", subscriptionId: "first", workspaceId: "workspace",
    cursor: "g1:1", messages: [data("one")],
  });
  let state: GraphState | undefined;
  const live = startSwarmGraphFeed(fake.client, scope, (next) => { state = next; });
  await vi.waitFor(() => expect(state?.status).toBe("live"));
  fake.receive({ type: "workspace.agent_graph.closed", payload: {
    workspaceId: "workspace", subscriptionId: "first", code: "access_denied",
  } });
  expect(state).toEqual({ status: "unavailable", messages: [] });
  live.stop();
  expect(fake.releases).not.toHaveBeenCalled();

  let resolve!: (value: Awaited<ReturnType<Client["subscribeAgentGraph"]>>) => void;
  fake.subscriptions.mockReturnValueOnce(new Promise((callback) => { resolve = callback; }));
  const next = startSwarmGraphFeed(fake.client, scope, () => {});
  next.stop();
  resolve({ requestId: "req", subscriptionId: "late", workspaceId: "workspace", cursor: "", messages: [] });
  await vi.waitFor(() => expect(fake.releases).toHaveBeenCalledExactlyOnceWith("late"));
});
