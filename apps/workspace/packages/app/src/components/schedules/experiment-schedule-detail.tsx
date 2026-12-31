import type { ScheduleRun, ScheduleSummary } from "@getpaseo/protocol/schedule/types";
import { useEffect, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { AdaptiveModalSheet } from "@/components/adaptive-modal-sheet";
import { Button } from "@/components/ui/button";
import { useHostRuntimeSnapshot, isHostRuntimeConnected } from "@/runtime/host-runtime";
import { formatCadence, resolveScheduleTitle } from "@/utils/schedule-format";
import { ExperimentHubPickup } from "./experiment-hub-pickup";

export function ExperimentScheduleDetail({ schedule, serverId, onClose }: {
  schedule: ScheduleSummary; serverId: string; onClose: () => void;
}) {
  const runtime = useHostRuntimeSnapshot(serverId);
  const client = isHostRuntimeConnected(runtime) ? runtime?.client : null;
  const serverInfo = client?.getLastServerInfoMessage();
  const [runs, setRuns] = useState<ScheduleRun[] | null>(null);
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  useEffect(() => {
    let current = true;
    setRuns(null);
    setError("");
    if (client?.getLastServerInfoMessage()?.serverId === serverId) {
      void client.scheduleLogs({ id: schedule.id }).then((result) => {
        if (!current) return;
        if (result.error) setError(result.error);
        else setRuns(result.runs);
      }).catch(() => { if (current) setError("Could not load invocation logs."); });
    }
    return () => { current = false; };
  }, [client, runtime?.connectionEpoch, schedule.id, revision, serverId]);

  if (schedule.target.type !== "experiment") return null;
  const target = schedule.target;
  return <AdaptiveModalSheet visible onClose={onClose} header={{ title: "Experiment schedule" }}>
    <View style={styles.content}>
      <Text accessibilityRole="header" style={styles.heading}>{resolveScheduleTitle(schedule)}</Text>
      <Text selectable style={styles.text}>Experiment: {target.experimentId}</Text>
      <Text selectable style={styles.text}>Host: {target.targetHostId}</Text>
      <Text selectable style={styles.text}>Workspace: {target.workspaceId}</Text>
      <Text style={styles.text}>Cadence: {formatCadence(schedule.cadence)}</Text>
      <Text style={styles.text}>Run limit: {schedule.maxRuns ?? "Unavailable"}</Text>
      <Text style={styles.text}>Ends: {schedule.expiresAt ? new Date(schedule.expiresAt).toLocaleString() : "No expiry"}</Text>
      {schedule.expiresAt ? <Text style={styles.text}>Duration: {Math.ceil((Date.parse(schedule.expiresAt) - Date.parse(schedule.createdAt)) / 86_400_000)} days</Text> : null}
      <Text style={styles.text}>Scope, cadence, and limits are fixed. Manage the schedule from its row menu.</Text>
      <ExperimentHubPickup schedule={{ ...schedule, target }} serverId={serverId} connected={!!client}
        connectionEpoch={runtime?.connectionEpoch}
        pairedHubSupported={serverInfo?.pairedHubMeasurements === 1}
        client={serverInfo?.serverId === serverId && serverInfo.hubExperimentPickup === 1 ? client ?? null : null} />
      <Text accessibilityRole="header" style={styles.heading}>Invocation log</Text>
      <Button variant="outline" disabled={!client} onPress={() => setRevision((value) => value + 1)} testID="experiment-schedule-refresh-logs">Refresh logs</Button>
      {!client ? <Text style={styles.text}>Reconnect to the host to load logs.</Text> : error ? <Text accessibilityRole="alert" style={styles.text}>{error}</Text>
        : runs === null ? <Text style={styles.text}>Loading invocation logs.</Text>
        : !runs.length ? <Text style={styles.text}>No invocations yet.</Text>
        : runs.map((run) => <View key={run.id} style={styles.entry}>
          <Text style={styles.heading}>{run.status === "succeeded" ? "Experiment invocation recorded" : run.status}</Text>
          <Text style={styles.text}>{new Date(run.startedAt).toLocaleString()}</Text>
          {run.experimentRunId ? <Text selectable style={styles.text}>Experiment run: {run.experimentRunId}</Text> : null}
          {run.output ? <Text selectable style={styles.text}>{run.output}</Text> : null}
          {run.error ? <Text selectable style={styles.text}>{run.error}</Text> : null}
        </View>)}
    </View>
  </AdaptiveModalSheet>;
}
const styles = StyleSheet.create((theme) => ({
  content: { padding: 16, gap: 10 },
  entry: { padding: 10, gap: 5, borderRadius: 10, backgroundColor: theme.colors.surface1 },
  heading: { color: theme.colors.foreground, fontWeight: "700" },
  text: { color: theme.colors.foregroundMuted, fontSize: 13 },
}));
