import type { DaemonClient } from "@getpaseo/client";
import type { AgentGraphMessage } from "@getpaseo/protocol/agent-graph";
import type { SessionOutboundMessage } from "@getpaseo/protocol/messages";

const WINDOW = 100;
const PAGE = 50;

type Client = Pick<
  DaemonClient,
  | "isConnected"
  | "getLastServerInfoMessage"
  | "subscribeConnectionStatus"
  | "subscribeRawMessages"
  | "listAgentGraphMessages"
  | "subscribeAgentGraph"
  | "releaseAgentGraphSubscription"
>;
type GraphEvent = Extract<
  SessionOutboundMessage,
  { type: "workspace.agent_graph.update" | "workspace.agent_graph.closed" }
>;

export type GraphState = {
  status: "loading" | "live" | "snapshot" | "offline" | "unavailable";
  messages: AgentGraphMessage[];
};

export function startSwarmGraphFeed(
  client: Client,
  scope: { workspaceId: string; runId?: string },
  publish: (state: GraphState) => void,
): { stop(): void; sent(message: AgentGraphMessage): void } {
  let alive = true;
  let epoch = 0;
  let connected = false;
  let id: string | undefined;
  let opening = false;
  let pending: GraphEvent[] = [];
  let cursor = "";
  let messages: AgentGraphMessage[] = [];
  let state: GraphState["status"] = "offline";

  const show = (status: GraphState["status"]) => {
    state = status;
    publish({ status, messages: status === "live" || status === "snapshot" ? messages : [] });
  };
  const inScope = (message: AgentGraphMessage) =>
    message.workspaceId === scope.workspaceId &&
    (scope.runId === undefined || message.runId === scope.runId);
  const insert = (incoming: AgentGraphMessage[]) => {
    const byId = new Map(messages.map((message) => [message.id, message]));
    for (const message of incoming) {
      if (inScope(message)) byId.set(message.id, message);
    }
    messages = [...byId.values()].slice(-WINDOW);
  };
  const release = (subscription: string) =>
    void client.releaseAgentGraphSubscription(subscription).catch(() => undefined);

  const receive = (message: GraphEvent) => {
    if (message.payload.subscriptionId !== id) return;
    if (message.type === "workspace.agent_graph.closed") {
      id = undefined;
      cursor = "";
      messages = [];
      show("unavailable");
      return;
    }
    if (!inScope(message.payload.message)) return;
    cursor = message.payload.cursor;
    insert([message.payload.message]);
    show("live");
  };
  const unsubscribeMessages = client.subscribeRawMessages((message) => {
    if (!alive || !connected ||
        (message.type !== "workspace.agent_graph.update" && message.type !== "workspace.agent_graph.closed") ||
        message.payload.workspaceId !== scope.workspaceId ||
        (message.type === "workspace.agent_graph.update" && !inScope(message.payload.message))) return;
    if (opening) {
      if (pending.length <= WINDOW) pending.push(message);
      return;
    }
    receive(message);
  });

  const connect = async (attempt: number) => {
    const current = () => alive && connected && attempt === epoch;
    const live = client.getLastServerInfoMessage()?.features?.workspaceAgentGraphLive === true;
    opening = live;
    pending = [];
    show("loading");
    try {
      if (!live) {
        const result = await client.listAgentGraphMessages({ ...scope, limit: PAGE });
        if (!current()) return;
        messages = [];
        insert(result.messages);
        show("snapshot");
        return;
      }
      const request = () => client.subscribeAgentGraph({ ...scope, after: cursor, limit: PAGE });
      const result = await request().catch((error: unknown) => {
        if (!current() || !cursor) throw error;
        // A restored host may no longer have this cursor. Reset once, using
        // the same workspace scope; a denied scope still cannot be opened.
        cursor = "";
        messages = [];
        return request();
      });
      if (!current()) {
        if (client.isConnected) release(result.subscriptionId);
        return;
      }
      opening = false;
      if (result.workspaceId !== scope.workspaceId || pending.length > WINDOW) {
        release(result.subscriptionId);
        throw new Error("Invalid graph subscription");
      }
      id = result.subscriptionId;
      cursor = result.cursor;
      insert(result.messages);
      show("live");
      const buffered = pending;
      pending = [];
      for (const message of buffered) receive(message);
    } catch {
      if (!current()) return;
      opening = false;
      pending = [];
      cursor = "";
      messages = [];
      show("unavailable");
    }
  };

  const unsubscribeConnection = client.subscribeConnectionStatus((connection) => {
    const next = connection.status === "connected";
    if (next === connected) return;
    connected = next;
    epoch += 1;
    id = undefined;
    opening = false;
    pending = [];
    if (connected) void connect(epoch);
    else show("offline");
  });

  return {
    stop() {
      alive = false;
      unsubscribeConnection();
      unsubscribeMessages();
      if (id) release(id);
      id = undefined;
    },
    sent(message) {
      if (alive && state === "snapshot") {
        insert([message]);
        show("snapshot");
      }
    },
  };
}
