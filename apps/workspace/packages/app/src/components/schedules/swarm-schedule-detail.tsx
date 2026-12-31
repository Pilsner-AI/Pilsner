import type { ScheduleRun, ScheduleSummary } from "@getpaseo/protocol/schedule/types";
import { useEffect, useState } from "react";
import { Modal, Platform, ScrollView, Text, View } from "react-native";
import { useIsCompactFormFactor } from "@/constants/layout";
import { StyleSheet } from "react-native-unistyles";
import { AdaptiveModalSheet } from "@/components/adaptive-modal-sheet";
import { Button } from "@/components/ui/button";
import { isHostRuntimeConnected, useHostRuntimeSnapshot } from "@/runtime/host-runtime";
import { formatCadence, resolveScheduleTitle } from "@/utils/schedule-format";

import { SwarmHubPickup } from "./swarm-hub-pickup";

export function SwarmScheduleDetail({ schedule, serverId, onClose }: {
  schedule: ScheduleSummary;
  serverId: string;
  onClose: () => void;
}) {
  const runtime = useHostRuntimeSnapshot(serverId);
  const compact = useIsCompactFormFactor();
  const info = runtime?.client?.getLastServerInfoMessage();
  const supported = info?.serverId === serverId && info.swarmSchedules === 1;
  const client = supported && isHostRuntimeConnected(runtime) ? runtime?.client : null;
  const [runs, setRuns] = useState<ScheduleRun[] | null>(null);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const target = schedule.target.type === "swarm" && schedule.target.targetHostId === serverId ? schedule.target : null;

  useEffect(() => {
    let current = true;
    setRuns(null);
    setError("");
    if (client && target) {
      void client.scheduleLogs({ id: schedule.id }).then((result) => {
        if (!current) return;
        if (result.error) setError(result.error);
        else setRuns(result.runs);
      }).catch(() => { if (current) setError("Could not load invocation logs."); });
    }
    return () => { current = false; };
  }, [client, runtime?.connectionEpoch, schedule.id, target, refresh]);

  if (!target || !supported) return null;
  const body = (
    <View style={styles.content}>
      <Text accessibilityRole="header" style={styles.heading}>{resolveScheduleTitle(schedule)}</Text>
      <Text selectable style={styles.text}>Swarm: {target.swarmId}</Text>
      <Text selectable style={styles.text}>Host: {target.targetHostId}</Text>
      <Text selectable style={styles.text}>Workspace: {target.workspaceId}</Text>
      <Text style={styles.text}>Policy revision: {target.policyRevision}</Text>
      <Text selectable style={styles.text}>Definition: {target.definitionDigest}</Text>
      <Text style={styles.text}>Cadence: {formatCadence(schedule.cadence)}</Text>
      <Text style={styles.text}>Run limit: {schedule.maxRuns ?? "Unavailable"}</Text>
      <Text style={styles.text}>Ends: {schedule.expiresAt ? new Date(schedule.expiresAt).toLocaleString() : "Unavailable"}</Text>
      <Text style={styles.text}>Each trigger queues one run. Dispatch, approvals, and review still happen in Swarms.</Text>
      {info.swarmHubSchedules === 1 ? <SwarmHubPickup schedule={{ ...schedule, target }}
        client={client ?? null} connectionEpoch={runtime?.connectionEpoch} /> : null}
      <Text accessibilityRole="header" style={styles.heading}>Invocation log</Text>
      <Button variant="outline" disabled={!client} onPress={() => setRefresh((value) => value + 1)}
        testID="swarm-schedule-refresh-logs">Refresh logs</Button>
      {!client ? <Text style={styles.text}>Reconnect to the host to load logs.</Text>
        : error ? <Text accessibilityRole="alert" style={styles.text}>{error}</Text>
        : runs === null ? <Text style={styles.text}>Loading invocation logs.</Text>
        : !runs.length ? <Text style={styles.text}>No invocations yet.</Text>
        : runs.map((run) => <View key={run.id} style={styles.entry}>
          <Text style={styles.heading}>{run.status === "succeeded" ? "Swarm run queued" : run.status === "failed" ? "Invocation failed" : "Invocation in progress"}</Text>
          <Text style={styles.text}>{new Date(run.startedAt).toLocaleString()}</Text>
          {run.swarmRunId ? <Text selectable style={styles.text}>Swarm run: {run.swarmRunId}</Text> : null}
          {run.output ? <Text selectable style={styles.text}>{run.output}</Text> : null}
          {run.error ? <Text selectable style={styles.text}>{run.error}</Text> : null}
        </View>)}
    </View>
  );
  if (compact && Platform.OS === "web") {
    return <Modal visible transparent onRequestClose={onClose}>
      <View style={styles.overlay}>
        <View style={styles.dialog} accessibilityViewIsModal>
          <View style={styles.header}>
            <Text accessibilityRole="header" style={styles.heading}>Swarm schedule</Text>
            <Button variant="outline" onPress={onClose}>Close</Button>
          </View>
          <ScrollView style={styles.scroll}>{body}</ScrollView>
        </View>
      </View>
    </Modal>;
  }
  return <AdaptiveModalSheet visible onClose={onClose} header={{ title: "Swarm schedule" }}>
    {body}
  </AdaptiveModalSheet>;
}

const styles = StyleSheet.create((theme) => ({
  overlay: { flex: 1, backgroundColor: "rgba(0,0,0,0.45)", justifyContent: "flex-end" },
  dialog: { maxHeight: "92%", backgroundColor: theme.colors.surface1, borderTopLeftRadius: 18, borderTopRightRadius: 18, overflow: "hidden" },
  header: { flexDirection: "row", justifyContent: "space-between", alignItems: "center", padding: 16, borderBottomColor: theme.colors.border, borderBottomWidth: 1 },
  scroll: { flexShrink: 1 },
  content: { padding: 16, gap: 10 },
  entry: { padding: 10, gap: 5, borderRadius: 10, backgroundColor: theme.colors.surface1 },
  heading: { color: theme.colors.foreground, fontWeight: "700" },
  text: { color: theme.colors.foregroundMuted, fontSize: 13 },
}));
