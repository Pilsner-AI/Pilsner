import { useIsFocused } from "expo-router/react-navigation";
import { useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ScrollView, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useShallow } from "zustand/shallow";
import { MenuHeader } from "@/components/headers/menu-header";
import { HostFilter } from "@/components/hosts/host-filter";
import { ALL_HOSTS_OPTION_ID } from "@/components/hosts/host-picker";
import { Button } from "@/components/ui/button";
import { useLocalDaemonServerId } from "@/hooks/use-is-local-daemon";
import { useAllDirectoryDemand } from "@/hooks/use-directory-demand";
import { getHostRuntimeStore, useHostRuntimeSnapshot, useHosts } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import type { HostProfile } from "@/types/host-connection";
import { navigateToAgent } from "@/utils/navigate-to-agent";
import { navigateToWorkspace } from "@/stores/navigation-active-workspace-store";
import { getStatusBucketLabel } from "@/hooks/sidebar-status-view-model";
import { attentionHostHints } from "./host-labels";
import { reviewConnection, WorkflowReviews } from "./workflow-reviews";
import { attentionKinds, getAttentionHostState, listAttentionRows, recentWorkspaceActivity, type AttentionRow } from "./model";

export function NeedsYouScreen() {
  const focused = useIsFocused();
  return focused ? <NeedsYouContent /> : <View style={styles.screen} />;
}

export function NeedsYouContent() {
  const { t } = useTranslation();
  const hosts = useHosts();
  const localServerId = useLocalDaemonServerId();
  const hints = useMemo(
    () => attentionHostHints(hosts, localServerId, (kind) => t(`settings.host.connectionKinds.${kind}`)),
    [hosts, localServerId, t],
  );
  const hostHint = useCallback((serverId: string) => hints.get(serverId), [hints]);
  const [filter, setFilter] = useState(ALL_HOSTS_OPTION_ID);
  const visibleHost = hosts.find(({ serverId }) => serverId === filter);
  const visibleHosts = visibleHost ? [visibleHost] : hosts;
  const serverIds = useMemo(() => hosts.map(({ serverId }) => serverId), [hosts]);
  useAllDirectoryDemand({ serverIds, enabled: true });
  return (
    <View style={styles.screen}>
      <MenuHeader title={t("needsYou.title")} />
      <ScrollView contentContainerStyle={styles.scroll} testID="needs-you">
        <View style={styles.column}>
          <Text style={styles.muted}>{t("needsYou.description")}</Text>
          {hosts.length > 1 ? (
            <HostFilter
              hosts={hosts}
              selectedHost={visibleHost?.serverId ?? ALL_HOSTS_OPTION_ID}
              onSelectHost={setFilter}
              triggerTestID="needs-you-host-filter"
              hostHint={hostHint}
              hostOptionTestID={(serverId) => `needs-you-host-${serverId}`}
            />
          ) : null}
          {hosts.length === 0 ? <Text style={styles.muted}>{t("needsYou.noHosts")}</Text> : null}
          {visibleHosts.map((host) => (
            <HostAttention key={host.serverId} host={host} hint={hints.get(host.serverId)} />
          ))}
        </View>
      </ScrollView>
    </View>
  );
}

function HostAttention({ host, hint }: { host: HostProfile; hint?: string }) {
  const { t } = useTranslation();
  const { serverId, label } = host;
  const displayLabel = hint ? label + ", " + hint : label;
  const snapshot = useHostRuntimeSnapshot(serverId);
  const session = useSessionStore(useShallow((state) => {
    const current = state.sessions[serverId];
    return current ? {
      agents: current.agents,
      pendingPermissions: current.pendingPermissions,
      workspaces: current.workspaces,
      workspaceAgentActivity: current.workspaceAgentActivity,
      client: current.client,
      clientGeneration: current.clientGeneration,
    } : undefined;
  }));
  const hostState = getAttentionHostState(serverId, snapshot);
  const reviews = reviewConnection(serverId, snapshot);
  const rows = useMemo(() => listAttentionRows(serverId, snapshot, session), [serverId, snapshot, session]);
  const recent = useMemo(() => recentWorkspaceActivity(serverId, snapshot, session), [serverId, snapshot, session]);
  const openWorkspace = (workspaceId: string) => {
    const runtime = getHostRuntimeStore();
    if (!runtime.getHosts().some((registered) => registered.serverId === serverId)) return;
    const live = runtime.getSnapshot(serverId);
    const current = useSessionStore.getState().sessions[serverId];
    if (!recentWorkspaceActivity(serverId, live, current).some((item) => item.workspaceId === workspaceId)) return;
    navigateToWorkspace({ serverId, workspaceId });
  };
  const openRow = (row: AttentionRow) => {
    const runtime = getHostRuntimeStore();
    if (!runtime.getHosts().some((registered) => registered.serverId === row.serverId)) return;
    const live = runtime.getSnapshot(row.serverId);
    const current = useSessionStore.getState().sessions[row.serverId];
    if (!listAttentionRows(row.serverId, live, current).some(({ key }) => key === row.key)) return;
    navigateToAgent({ serverId: row.serverId, agentId: row.agentId });
  };
  return (
    <View style={styles.host} testID={`needs-you-group-${serverId}`}>
      <View style={styles.identity}>
        <Text accessibilityRole="header" accessibilityLabel={displayLabel} style={styles.hostTitle}>{label}</Text>
        {hint ? <Text accessible={false} style={styles.muted}>{hint}</Text> : null}
      </View>
      {hostState !== "ready" ? (
        <Text style={styles.muted} accessibilityLiveRegion="polite">
          {reviews && hostState === "unavailable" ? t("needsYou.workflows.agentUnavailable") : t(`needsYou.status.${hostState}`)}
        </Text>
      ) : rows.length === 0 && !reviews ? (
        <Text style={styles.muted} accessibilityLiveRegion="polite">{t("needsYou.empty")}</Text>
      ) : attentionKinds.map((kind) => {
        const group = rows.filter((row) => row.kind === kind);
        if (!group.length) return null;
        const count = group.reduce((total, row) => total + row.count, 0);
        return (
          <View key={kind} style={styles.group}>
            <Text accessibilityRole="header" style={styles.muted}>
              {t("needsYou.groupCount", { name: t(`needsYou.groups.${kind}`), count })}
            </Text>
            {group.map((row) => {
              const name = row.agentTitle ?? t("needsYou.untitled");
              return (
                <Button
                  key={row.key}
                  variant="outline"
                  accessibilityLabel={t("needsYou.openAgent", { name, host: displayLabel })}
                  onPress={() => openRow(row)}
                >
                  {name}
                </Button>
              );
            })}
          </View>
        );
      })}
      {reviews ? (
        <WorkflowReviews key={JSON.stringify([serverId, reviews.clientGeneration, reviews.connectionEpoch])}
          scope={reviews} displayLabel={displayLabel} otherwiseEmpty={hostState === "ready" && rows.length === 0}
          workspaces={session?.client === reviews.client && session.clientGeneration === reviews.clientGeneration
            ? session.workspaces : undefined} />
      ) : null}
      {recent.length > 0 ? (
        <View style={styles.group}>
          <Text accessibilityRole="header" style={styles.muted}>{t("shell.commandCenter.recentWorkspaces")}</Text>
          {recent.map(({ workspaceId, name, status }) => {
            const label = getStatusBucketLabel(status, t);
            return (
              <Button
                key={workspaceId}
                variant="outline"
                accessibilityLabel={t("shell.commandCenter.open", { name: [name, label, displayLabel].join(", ") })}
                onPress={() => openWorkspace(workspaceId)}
              >
                {[label, name].join(" · ")}
              </Button>
            );
          })}
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  screen: { flex: 1, minHeight: 0, backgroundColor: theme.colors.surface0 },
  scroll: { padding: theme.spacing[4], paddingBottom: theme.spacing[8] },
  column: { width: "100%", maxWidth: 720, alignSelf: "center", gap: theme.spacing[4] },
  host: {
    padding: theme.spacing[4],
    borderColor: theme.colors.border,
    borderWidth: theme.borderWidth[1],
    borderRadius: theme.borderRadius.lg,
    gap: theme.spacing[3],
  },
  identity: { gap: 2 },
  hostTitle: {
    fontSize: theme.fontSize.lg, color: theme.colors.foreground, fontWeight: theme.fontWeight.semibold,
  },
  group: { gap: theme.spacing[2] },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.base },
}));
