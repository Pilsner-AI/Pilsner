import type { DaemonClient } from "@getpaseo/client";
import {
  WorkspaceSwarmHandoffsResponseSchema,
  type SwarmHandoffSnapshot, type SwarmInspect, type SwarmRun,
} from "@getpaseo/protocol/swarm";
import { randomUUID } from "expo-crypto";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import type { RelayLink } from "@/devices/native-relay-link-contract";
import { Button } from "./ui/button";

export const handoffsUnavailable = "Handoffs are unavailable. Refresh Swarms to check this run and your access.";
const stages = {
  waitingEvidence: ["waiting_evidence", "Waiting for evidence"],
  completed: ["completed", "Completed"],
  failed: ["failed", "Failed"],
  canceled: ["canceled", "Canceled"],
} as const;
type Props = {
  detail: SwarmInspect; run: SwarmRun; disabled: boolean; onUnavailable: () => void;
} & ({ client: DaemonClient } | { link: RelayLink; registrationId: string });

export function PairedSwarmHandoffs(props: Props) {
  const { detail, run } = props;
  if (detail.pairedSwarmHandoffs !== 1 || run.swarmId !== detail.swarm.id || detail.runId !== run.id) return null;
  const key = JSON.stringify([detail.swarm.workspaceId, run.swarmId, run.id, run.revision,
    "registrationId" in props ? props.registrationId : null]);
  return <RunHandoffs key={key} {...props} />;
}

function RunHandoffs(props: Props) {
  const { detail, run, disabled, onUnavailable } = props;
  const source = "link" in props ? props.link : props.client;
  const [snapshot, setSnapshot] = useState<SwarmHandoffSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const pending = useRef<string | null>(null);

  function clear() {
    pending.current = null;
    setSnapshot(null);
    setLoading(false);
  }
  useLayoutEffect(() => {
    clear();
    return () => { pending.current = null; };
  }, [source]);

  async function read() {
    if (pending.current || disabled) return;
    const requestId = randomUUID();
    const { workspaceId } = detail.swarm;
    const fields = { workspaceId, swarmId: run.swarmId, runId: run.id, expectedRunRevision: run.revision, requestId };
    pending.current = requestId;
    setSnapshot(null);
    setLoading(true);
    try {
      let result: unknown;
      if ("link" in props) {
        const reply = await props.link({
          op: "swarmHandoffs", registrationId: props.registrationId,
          request: { type: "workspace.swarm.handoffs.request", ...fields },
        });
        if (!reply.ok) throw new Error();
        result = reply.result;
      } else {
        result = { type: "workspace.swarm.handoffs.response", payload: await props.client.getSwarmHandoffs(fields) };
      }
      if (pending.current !== requestId) return;
      const { payload } = WorkspaceSwarmHandoffsResponseSchema.parse(result);
      if (payload.requestId !== requestId || payload.workspaceId !== workspaceId ||
          payload.swarmId !== run.swarmId || payload.runId !== run.id || payload.revision !== run.revision ||
          new Set(payload.handoffs.map(row => row.attemptId)).size !== payload.handoffs.length) throw new Error();
      for (const row of payload.handoffs) {
        if (!Number.isFinite(Date.parse(row.handedOffAt)) || !detail.swarm.nodes.some(node => node.id === row.nodeId) ||
            !detail.attempts.some(attempt => attempt.id === row.attemptId && attempt.nodeId === row.nodeId &&
              attempt.runId === run.id && attempt.status === stages[row.stage][0])) throw new Error();
      }
      setSnapshot(payload);
    } catch {
      if (pending.current === requestId) onUnavailable();
    } finally {
      if (pending.current === requestId) { pending.current = null; setLoading(false); }
    }
  }
  if (!snapshot && !loading) return <Button variant="secondary" disabled={disabled} onPress={() => void read()}>View handoffs</Button>;
  return <View style={styles.section}>
    <View style={styles.header}>
      <Text accessibilityRole="header" style={styles.heading}>Handoffs</Text>
      <View style={styles.actions}>
        <Button variant="ghost" size="sm" accessibilityLabel="Refresh handoffs" loading={loading}
          disabled={loading || disabled} onPress={() => void read()}>Refresh</Button>
        <Button variant="ghost" size="sm" accessibilityLabel="Close handoffs" onPress={clear}>Close</Button>
      </View>
    </View>
    {snapshot && !snapshot.handoffs.length ? <Text style={styles.note}>No manual handoffs in this run.</Text> : null}
    {snapshot?.handoffs.map(row => <View key={row.attemptId} style={styles.row}>
      <Text style={styles.heading}>{detail.swarm.nodes.find(node => node.id === row.nodeId)?.title}</Text>
      <Text style={styles.note}>{stages[row.stage][1]}</Text>
      <Text style={styles.note}>{new Date(row.handedOffAt).toLocaleString()}</Text>
    </View>)}
    {snapshot?.hasMore ? <Text style={styles.note}>Showing the first 64 handoffs. Open this run on its host for the full list.</Text> : null}
  </View>;
}

const styles = StyleSheet.create(theme => ({
  section: { gap: theme.spacing[3], width: "100%" },
  header: { flexDirection: "row", alignItems: "center", flexWrap: "wrap", justifyContent: "space-between", gap: theme.spacing[2] },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[1] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  row: { gap: theme.spacing[1], paddingVertical: theme.spacing[2], borderTopWidth: 1, borderColor: theme.colors.border },
}));
