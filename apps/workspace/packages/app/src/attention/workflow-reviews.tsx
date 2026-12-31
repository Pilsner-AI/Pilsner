import type { DaemonClient } from "@getpaseo/client";
import type { WorkflowAttentionItem } from "@getpaseo/protocol/messages";
import { lazy, Suspense, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { getHostRuntimeStore, type HostRuntimeSnapshot } from "@/runtime/host-runtime";
import type { SessionState } from "@/stores/session-store";

const ExperimentsPanel = lazy(() => import("@/components/experiments-panel").then(m => ({ default: m.ExperimentsPanel })));
const SwarmPanel = lazy(() => import("@/components/swarm-panel").then(m => ({ default: m.SwarmPanel })));

type Inbox = Awaited<ReturnType<DaemonClient["listWorkflowAttention"]>>;
type Identity = Pick<HostRuntimeSnapshot, "clientGeneration" | "connectionEpoch"> & {
  client: DaemonClient; serverId: string;
};

export function reviewConnection(serverId: string, snapshot: HostRuntimeSnapshot | null) {
  const client = snapshot?.client;
  if (snapshot?.connectionStatus !== "online" || !client?.isConnected) return null;
  const info = client.getLastServerInfoMessage();
  if (info?.serverId !== serverId || info.workflowAttention !== 1) return null;
  return { serverId, client, clientGeneration: snapshot.clientGeneration, connectionEpoch: snapshot.connectionEpoch };
}

function current(scope: Identity) {
  const runtime = getHostRuntimeStore();
  if (!runtime.getHosts().some(host => host.serverId === scope.serverId)) return false;
  const live = reviewConnection(scope.serverId, runtime.getSnapshot(scope.serverId));
  return live?.client === scope.client && live.clientGeneration === scope.clientGeneration &&
    live.connectionEpoch === scope.connectionEpoch;
}

export function WorkflowReviews({ scope, displayLabel, workspaces, otherwiseEmpty }: {
  scope: Identity;
  displayLabel: string;
  workspaces?: SessionState["workspaces"];
  otherwiseEmpty: boolean;
}) {
  const { t } = useTranslation();
  const { serverId, client, clientGeneration, connectionEpoch } = scope;
  const [result, setResult] = useState<{ client: DaemonClient; data: Inbox | null }>();
  const [selected, setSelected] = useState<{ client: DaemonClient; item: WorkflowAttentionItem }>();
  const [refresh, setRefresh] = useState(0);
  const active = selected?.client === client ? selected.item : undefined;
  useEffect(() => {
    const request = new AbortController();
    const identity = { serverId, client, clientGeneration, connectionEpoch };
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function poll() {
      if (!current(identity)) return;
      try {
        const data = await client.listWorkflowAttention(request.signal);
        if (data.serverId !== serverId) throw new Error("Host changed");
        if (!request.signal.aborted && current(identity)) setResult({ client, data });
      } catch {
        if (!request.signal.aborted) setResult({ client, data: null });
      } finally {
        if (!request.signal.aborted) timer = setTimeout(() => void poll(), 10_000);
      }
    }
    if (!active) void poll();
    return () => { request.abort(); clearTimeout(timer); };
  }, [serverId, client, clientGeneration, connectionEpoch, refresh, active]);

  const inbox = result?.client === client ? result.data : undefined;
  function close() {
    setSelected(undefined);
    setResult(undefined);
  }
  if (inbox === undefined) return <ActivityIndicator accessibilityLabel={t("needsYou.status.syncing")} />;
  if (inbox === null) return <Button variant="outline" onPress={() => {
    setResult(undefined);
    setRefresh(n => n + 1);
  }}>{t("needsYou.workflows.retry")}</Button>;
  if (!inbox.items.length) return otherwiseEmpty
    ? <Text style={styles.muted} accessibilityLiveRegion="polite">{t("needsYou.empty")}</Text> : null;
  return <View style={styles.group}>
    <Text accessibilityRole="header" style={styles.muted}>{t("needsYou.workflows.title")}</Text>
    {inbox.items.map(item => {
      const workspace = workspaces?.get(item.workspaceId);
      const label = t(`needsYou.workflows.${item.kind}`);
      const heading = item.count > 1 ? t("needsYou.groupCount", { name: label, count: item.count }) : label;
      const target = workspace?.title?.trim() || workspace?.name || item.workspaceId;
      return <Button key={JSON.stringify([item.kind, item.runId])} variant="outline" numberOfLines={3}
        accessibilityLabel={t("needsYou.openAgent", { name: [heading, item.title, target].join(", "), host: displayLabel })}
        onPress={() => { if (current(scope)) setSelected({ client, item }); }}>
        {[heading, item.title, target].join(" · ")}
      </Button>;
    })}
    {inbox.hasMore ? <Text style={styles.muted}>{t("needsYou.workflows.more")}</Text> : null}
    {active ? <Suspense fallback={<ActivityIndicator />}>
      {active.kind === "experimentReview"
        ? <ExperimentsPanel visible serverId={serverId} workspaceId={active.workspaceId} reviewTarget={active} onClose={close} />
        : <SwarmPanel visible connected client={client} workspaceId={active.workspaceId}
            reviewTarget={{ subjectId: active.subjectId, runId: active.runId, kind: active.kind }} onClose={close} />}
    </Suspense> : null}
  </View>;
}

const styles = StyleSheet.create(theme => ({
  group: { gap: theme.spacing[2] },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.base },
}));
