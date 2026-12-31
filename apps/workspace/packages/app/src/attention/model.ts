import type { HostRuntimeSnapshot } from "@/runtime/host-runtime";
import type { SessionState } from "@/stores/session-store";
import { deriveEffectiveWorkspaceStatus } from "@/workspace-status";

export const attentionKinds = ["approval", "review", "question", "decision"] as const;
export type AttentionKind = (typeof attentionKinds)[number];

export interface AttentionRow {
  key: string;
  serverId: string;
  agentId: string;
  agentTitle: string | null;
  kind: AttentionKind;
  count: number;
}

type AttentionSession = Pick<SessionState, "agents" | "pendingPermissions" | "client" | "clientGeneration">;
type AttentionConnection = Pick<HostRuntimeSnapshot, "connectionStatus" | "agentDirectoryStatus" | "client" | "clientGeneration">;

type ActivitySession = Pick<SessionState, "workspaces" | "workspaceAgentActivity" | "client" | "clientGeneration">;

// A generic push may be a completion, not an owner-only permission request.
// Only use the directory the current connection has actually synchronized.
export function recentWorkspaceActivity(
  serverId: string,
  connection: AttentionConnection | null,
  session: ActivitySession | undefined,
) {
  if (!session || connection?.connectionStatus !== "online" ||
      connection.agentDirectoryStatus !== "ready" || !connection.client?.isConnected ||
      connection.client !== session.client || connection.clientGeneration !== session.clientGeneration ||
      connection.client.getLastServerInfoMessage()?.serverId !== serverId) return [];
  const items = [];
  for (const workspace of session.workspaces.values()) {
    if (workspace.background || workspace.archivingAt || workspace.parentWorkspaceId) continue;
    const { status, enteredAt } = deriveEffectiveWorkspaceStatus({
      serverId, workspace, workspaceAgentActivity: session.workspaceAgentActivity,
    });
    const time = enteredAt ?? workspace.lastUserMessageAt ?? workspace.createdAt;
    items.push({
      workspaceId: workspace.id,
      name: workspace.title?.trim() || workspace.name,
      status,
      time: time?.getTime() || 0,
    });
  }
  return items.sort((a, b) => b.time - a.time || a.name.localeCompare(b.name)).slice(0, 5);
}

export function getAttentionHostState(serverId: string, connection: AttentionConnection | null) {
  if (connection?.connectionStatus === "connecting") return "connecting";
  if (connection?.connectionStatus !== "online") return "offline";
  if (!connection.client?.isConnected) return "offline";
  const hello = connection.client?.getLastServerInfoMessage();
  // The daemon only advertises this capability to sessions with owner permission controls.
  if (hello?.serverId !== serverId || hello.features?.toolPolicyEvaluation !== true) {
    return "unavailable";
  }
  if (connection.agentDirectoryStatus === "ready") return "ready";
  if (connection.agentDirectoryStatus === "initial_loading" ||
      connection.agentDirectoryStatus === "revalidating" ||
      connection.agentDirectoryStatus === "idle") return "syncing";
  return "unavailable";
}

export function listAttentionRows(
  serverId: string,
  connection: AttentionConnection | null,
  session: AttentionSession | undefined,
): AttentionRow[] {
  if (!session || !connection || session.client !== connection.client ||
      session.clientGeneration !== connection.clientGeneration ||
      getAttentionHostState(serverId, connection) !== "ready") return [];

  const rows = new Map<string, AttentionRow>();
  for (const { agentId, request } of session.pendingPermissions.values()) {
    const agent = session.agents.get(agentId);
    if (!agent || agent.archivedAt || agent.background) continue;
    const kind: AttentionKind = request.kind === "plan" ? "review"
      : request.kind === "tool" ? "approval"
      : request.kind === "question" ? "question" : "decision";
    const key = JSON.stringify([serverId, agentId, kind]);
    const row = rows.get(key);
    if (row) row.count += 1;
    else rows.set(key, { key, serverId, agentId, agentTitle: agent.title ?? null, kind, count: 1 });
  }
  return [...rows.values()];
}
