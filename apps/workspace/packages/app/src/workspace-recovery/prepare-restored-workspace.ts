import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import { collectAllPanes, collectAllTabs } from "@/stores/workspace-layout-actions";
import { useWorkspaceLayoutStore } from "@/stores/workspace-layout-store";
import { planTimelineTailFetch } from "@/timeline/timeline-sync-plan";
import { buildAgentDirectoryState } from "@/utils/agent-directory-sync";
import { deriveWorkspaceAgentVisibility } from "@/workspace-tabs/agent-visibility";
import { buildWorkspaceTabPersistenceKey } from "@/workspace-tabs/model";

export async function prepareRestoredWorkspace(
  client: DaemonClient,
  serverId: string,
  workspaceId: string,
  isCurrent: () => boolean = () => true,
) {
  const { entries } = await client.fetchAgents({ filter: { workspaceId } });
  if (!isCurrent()) return;
  const { agents } = buildAgentDirectoryState({ serverId, entries });
  const runtime = getHostRuntimeStore();
  for (const agent of agents.values()) {
    if (agent.workspaceId === workspaceId && !agent.archivedAt) {
      runtime.acceptAgentSnapshot(serverId, agent);
    }
  }
  const session = useSessionStore.getState().sessions[serverId];
  const { activeAgentIds, autoOpenAgentIds } = deriveWorkspaceAgentVisibility({
    sessionAgents: session?.agents,
    agentDetails: session?.agentDetails,
    workspaceId,
  });
  const key = buildWorkspaceTabPersistenceKey({ serverId, workspaceId });
  const layout = key ? useWorkspaceLayoutStore.getState().layoutByWorkspace[key] : undefined;
  const visible = new Set<string>();
  if (layout) {
    const focused = new Set(collectAllPanes(layout.root).map((pane) => pane.focusedTabId));
    for (const { tabId, target } of collectAllTabs(layout.root)) {
      if (focused.has(tabId) && target.kind === "agent" && activeAgentIds.has(target.agentId)) {
        visible.add(target.agentId);
      }
    }
  }
  const first = autoOpenAgentIds.values().next().value;
  if (visible.size === 0 && first) visible.add(first);
  await Promise.all(
    [...visible].map((agentId) =>
      runtime.fetchAgentTimeline(serverId, agentId, planTimelineTailFetch()),
    ),
  );
}
