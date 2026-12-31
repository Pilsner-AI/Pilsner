import type { DaemonClient } from "@getpaseo/client";
import type { SwarmScheduleTarget } from "@getpaseo/protocol/schedule/types";
import type { SwarmInspect } from "@getpaseo/protocol/swarm";
import { useQueryClient } from "@tanstack/react-query";
import { randomUUID } from "expo-crypto";
import { useLayoutEffect, useRef, useState } from "react";
import Check from "lucide-react-native/icons/check";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import { SwarmButton } from "@/components/swarm-node-controls";
import { useCheckboxSpaceKey } from "@/components/ui/checkbox";
import { schedulesQueryBaseKey } from "@/schedules/aggregated-schedules";

const cadences = [{ label: "Hourly", everyMs: 3_600_000 }, { label: "Daily", everyMs: 86_400_000 }] as const;

export function swarmScheduleBinding(detail: SwarmInspect, serverId: string, workspaceId: string): SwarmScheduleTarget | null {
  if (detail.swarm.workspaceId !== workspaceId || detail.swarm.ownerId !== "local-owner" ||
      detail.incomingPairedAgent || !detail.policyRevision || !detail.scheduleDefinitionDigest) return null;
  return {
    type: "swarm", swarmId: detail.swarm.id, workspaceId, targetHostId: serverId,
    policyRevision: detail.policyRevision, definitionDigest: detail.scheduleDefinitionDigest,
  };
}

export function swarmScheduleKey(binding: SwarmScheduleTarget): string {
  return JSON.stringify([binding.targetHostId, binding.workspaceId, binding.swarmId, binding.policyRevision, binding.definitionDigest]);
}

export function SwarmScheduleForm({ client, binding, title, hostLabel, disabled, isCurrent, onClose }: {
  client: DaemonClient;
  binding: SwarmScheduleTarget;
  title: string;
  hostLabel: string;
  disabled: boolean;
  isCurrent: () => boolean;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const [cadence, setCadence] = useState<(typeof cadences)[number]>(cadences[0]);
  const [count, setCount] = useState("4");
  const [days, setDays] = useState("7");
  const [confirmed, setConfirmed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [stale, setStale] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const mounted = useRef(false);
  const receipt = useRef<{ key: string; id: string } | null>(null);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useLayoutEffect(() => { if (disabled) setConfirmed(false); }, [disabled]);

  const maxRuns = Number(count);
  const duration = Number(days);
  const minDays = cadence.label === "Daily" ? 2 : 1;
  const validLimits = /^\d+$/.test(count) && maxRuns >= 1 && maxRuns <= 32 &&
    /^\d+$/.test(days) && duration >= minDays && duration <= 30;
  const readOnly = disabled || saving || stale;
  const toggle = () => setConfirmed((value) => !value);
  const space = useCheckboxSpaceKey(toggle, readOnly || !validLimits);
  const submit = async () => {
    if (readOnly || !confirmed || !validLimits || pending.current || !isCurrent()) return;
    pending.current = true;
    setSaving(true);
    setError("");
    try {
      const current = await client.inspectSwarm(binding.swarmId);
      if (!mounted.current || !isCurrent()) return;
      const info = client.getLastServerInfoMessage();
      const snapshot = swarmScheduleBinding(current, binding.targetHostId, binding.workspaceId);
      if (info?.swarmSchedules !== 1 || info.serverId !== binding.targetHostId ||
          !snapshot || swarmScheduleKey(snapshot) !== swarmScheduleKey(binding)) {
        setStale(true);
        setError("This saved Swarm changed. Close this form and review the current definition before scheduling.");
        return;
      }

      const key = JSON.stringify([swarmScheduleKey(binding), cadence.everyMs, maxRuns, duration]);
      if (receipt.current?.key !== key) receipt.current = { key, id: randomUUID() };
      const result = await client.scheduleCreate({
        requestId: receipt.current.id, name: title, target: binding, cadence: { type: "every", everyMs: cadence.everyMs },
        maxRuns, expiresIn: `${duration}d`,
      });
      if (result.error) throw new Error(result.error);
      if (!result.schedule) throw new Error("The host did not confirm the Swarm schedule.");
      void queryClient.invalidateQueries({ queryKey: schedulesQueryBaseKey });
      if (mounted.current && isCurrent()) onClose();
    } catch (caught) {
      if (mounted.current) setError(caught instanceof Error ? caught.message : "Could not schedule the Swarm.");
    } finally {
      pending.current = false;
      if (mounted.current) setSaving(false);
    }
  };

  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.heading}>Schedule saved Swarm</Text>
    <Text style={styles.copy}>Workflow: {title}</Text>
    <Text selectable style={styles.copy}>Host: {hostLabel} ({binding.targetHostId})</Text>
    <Text selectable style={styles.copy}>Workspace: {binding.workspaceId}</Text>
    <Text style={styles.copy}>Policy revision: {binding.policyRevision}</Text>
    <Text selectable style={styles.copy}>Definition: {binding.definitionDigest}</Text>
    <Text style={styles.heading}>Cadence</Text>
    <View style={styles.actions}>{cadences.map((option) => <SwarmButton key={option.label}
      title={option.label} large pressed={cadence === option}
      disabled={readOnly} onPress={() => { setCadence(option); setConfirmed(false); }} />)}</View>
    <View style={styles.actions}>
      <View style={styles.field}>
        <Text style={styles.copy}>Runs (1 to 32)</Text>
        <TextInput style={styles.input} accessibilityLabel="Swarm run limit" keyboardType="number-pad" value={count}
          maxLength={2} onChangeText={(value) => { setCount(value); setConfirmed(false); }} editable={!readOnly} />
      </View>
      <View style={styles.field}>
        <Text style={styles.copy}>Days ({minDays} to 30)</Text>
        <TextInput style={styles.input} accessibilityLabel="Swarm schedule duration" keyboardType="number-pad" value={days}
          maxLength={2} onChangeText={(value) => { setDays(value); setConfirmed(false); }} editable={!readOnly} />
      </View>
    </View>
    {!validLimits ? <Text accessibilityRole="alert" style={styles.error}>
      Choose 1 to 32 runs and {minDays} to 30 days. The first run must fall before expiry.
    </Text> : null}
    <Text style={styles.copy}>
      Each trigger queues one run of this frozen workflow. Steps still need dispatch, approvals, and review. The schedule does not spend automatically.
    </Text>
    <Pressable style={styles.confirm} accessibilityLabel="Confirm frozen Swarm schedule" testID="swarm-schedule-confirm"
      accessibilityRole="checkbox" accessibilityState={{ checked: confirmed, disabled: readOnly || !validLimits }}
      aria-checked={confirmed} disabled={readOnly || !validLimits} onPress={toggle} {...space}>
      <View style={[styles.box, confirmed && styles.checked]}>{confirmed ? <Check size={15} color="#161c24" /> : null}</View>
      <Text style={styles.copy}>I confirm this scope, cadence, and these limits.</Text>
    </Pressable>
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
    <View style={styles.actions}>
      <SwarmButton large title="Cancel scheduling" disabled={saving} onPress={onClose} />
      <SwarmButton large title={saving ? "Creating schedule..." : "Create Swarm schedule"}
        disabled={readOnly || !confirmed || !validLimits} onPress={() => void submit()} testID="swarm-schedule-create" />
    </View>
  </View>;
}

const styles = StyleSheet.create({
  card: { padding: 12, gap: 8, borderRadius: 10, borderLeftWidth: 2, borderColor: "#f1b24a", backgroundColor: "#222c39" },
  heading: { color: "#f7f8fa", fontWeight: "700" },
  copy: { color: "#c9d3e1", fontSize: 13, lineHeight: 18, flexShrink: 1 },
  field: { gap: 4, flexGrow: 1, flexBasis: 98 },
  input: { color: "#f7f8fa", fontSize: 14, minHeight: 44, backgroundColor: "#1b222c", borderWidth: 1, borderColor: "#68798f", borderRadius: 8, padding: 8 },
  error: { color: "#ffb4b7", fontSize: 13 },
  box: { width: 20, height: 20, borderWidth: 1, borderColor: "#abb8c8", borderRadius: 4, alignItems: "center", justifyContent: "center" },
  checked: { backgroundColor: "#f1b24a", borderColor: "#f1b24a" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 6 },
  confirm: { flexDirection: "row", alignItems: "center", gap: 8, paddingVertical: 8 },
});
