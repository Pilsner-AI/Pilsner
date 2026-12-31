import type { DaemonClient } from "@getpaseo/client";
import {
  HubSwarmMeasurementTransferSchema, sameHubMeasurementPin, SwarmNodeSchema, WorkspaceSwarmHubTargetResponseSchema,
  type HubSwarmMeasurementTransfer, type SwarmHubTarget, type SwarmInspect, type SwarmNode, type SwarmRun,
} from "@getpaseo/protocol/swarm";
import { randomUUID } from "expo-crypto";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";

import { measurementDestinations, type MeasurementDestination } from "./swarm-measurement-picker";
import { focusReview } from "./swarm-review-focus";

const prefix = "pilsner-swarm-research-v1:";
const maxTransfer = 4096;

export type HubMeasurementHost = { id: string; label: string };
export type PairedHubSource = Pick<DaemonClient, "getLastServerInfoMessage" | "getConnectionState" | "subscribeConnectionStatus" | "listHosts" | "resolveSwarmHubTarget">;
export type ReviewedPairedHub = { host: MeasurementDestination; receipt: SwarmHubTarget; current: () => boolean };

function pairedConnectionCurrent(client: PairedHubSource, sourceId: string) {
  const state = client.getConnectionState();
  const info = client.getLastServerInfoMessage();
  return () => state.status === "connected" && client.getConnectionState() === state &&
    (info?.pairedHubMeasurements === 1 || info?.managedHubResearchSource === 1) &&
    info.serverId === sourceId && client.getLastServerInfoMessage() === info;
}

async function resolvePairedHub(
  client: PairedHubSource, sourceId: string, workspaceId: string, transfer: HubSwarmMeasurementTransfer,
): Promise<ReviewedPairedHub> {
  const current = pairedConnectionCurrent(client, sourceId);
  const { hostId, experimentId, ...hubMeasurement } = transfer;
  const invalid = () => !current() || transfer.expiresMs <= Date.now();
  if (invalid()) throw new Error("Reconnect and review a current Hub transfer.");
  const managed = client.getLastServerInfoMessage()?.managedHubResearchSource === 1;
  const host = managed ? undefined :
    measurementDestinations(await client.listHosts(), sourceId).find(item => item.serverId === hostId);
  // Paired hosts connect on demand. Even a reachable registration can show
  // "offline" between requests; the authenticated review proves reachability.
  if (invalid() || (!managed && !host)) {
    throw new Error("This transfer does not name an available paired host.");
  }
  const requestId = randomUUID();
  const response = await client.resolveSwarmHubTarget({ requestId, workspaceId, hostId, experimentId, hubMeasurement });
  const result = WorkspaceSwarmHubTargetResponseSchema.safeParse({
    type: "workspace.swarm.hub-target.response", payload: response,
  });
  if (!result.success || invalid()) throw new Error("The paired Hub transfer could not be verified.");
  const receipt = result.data.payload;
  if (receipt.requestId !== requestId || receipt.workspaceId !== workspaceId || receipt.hostId !== hostId ||
      receipt.experimentId !== experimentId || !sameHubMeasurementPin(receipt.hubMeasurement, hubMeasurement) ||
      !!receipt.managed !== managed || (host && receipt.registrationId !== host.registrationId)) {
    throw new Error("The paired host did not confirm the exact Hub transfer.");
  }
  return { host: host ?? { serverId: hostId, registrationId: receipt.registrationId, label: "Paired Research host" },
    receipt, current };
}

export function parseHubTransfer(raw: string) {
  if (raw.length > maxTransfer || !raw.startsWith(prefix)) return null;
  const json = raw.slice(prefix.length);
  if (!json.startsWith("{") || !json.endsWith("}")) return null;
  try {
    const parsed = HubSwarmMeasurementTransferSchema.safeParse(JSON.parse(json));
    if (!parsed.success) return null;
    // Each accepted value is a scalar. Compare decoded keys, including escaped spellings.
    const keys = new Set<string>();
    for (const token of json.matchAll(/"(?:\\[\s\S]|[^"\\])*"/g)) {
      if (!/^\s*:/.test(json.slice(token.index + token[0].length))) continue;
      const key = JSON.parse(token[0]);
      if (keys.has(key)) return null;
      keys.add(key);
    }
    return parsed.data;
  } catch {
    return null;
  }
}

export function useHubMeasurementExpiry(expiresMs: number | undefined) {
  const [, refresh] = useState(0);
  useEffect(() => {
    if (expiresMs === undefined) return;
    let timer: ReturnType<typeof setTimeout>;
    function schedule() {
      const remaining = expiresMs! - Date.now();
      if (remaining <= 0) refresh(value => value + 1);
      else timer = setTimeout(schedule, Math.min(remaining, 2_147_483_647));
    }
    schedule();
    return () => clearTimeout(timer);
  }, [expiresMs]);
  return expiresMs !== undefined && expiresMs <= Date.now();
}

export function hubTargetError(
  target: { workspaceId: string; hostId?: string; expiresMs: number },
  workspaceId: string, host: HubMeasurementHost | undefined,
) {
  if (!host) return "Open Swarms on a supported local owner connection.";
  if (!target.hostId || target.hostId !== host.id) return "This transfer names a different host.";
  if (target.workspaceId !== workspaceId) return "This transfer names a different workspace.";
  if (target.expiresMs <= Date.now()) return "This transfer expired. Get a fresh transfer from Hub Research.";
  return null;
}

export function hubDispatchAttempt(detail: SwarmInspect, run: SwarmRun, node: SwarmNode, host?: HubMeasurementHost) {
  const pin = node.hubMeasurement;
  if (!pin || node.pairedMeasurement || !host || !SwarmNodeSchema.safeParse(node).success || detail.incomingPairedAgent ||
    detail.policyRevision === undefined ||
    (detail.runId !== undefined && detail.runId !== run.id) ||
    !["running", "queued"].includes(run.status) ||
    hubTargetError({ ...pin, hostId: node.hostId }, detail.swarm.workspaceId, host) ||
    !detail.policy.hostAllowlist.includes(host.id)) return undefined;
  return detail.attempts.find(attempt => attempt.nodeId === node.id && attempt.runId === run.id &&
    attempt.attempt === 1 && attempt.status === "queued" && detail.dispatchableAttemptIds?.includes(attempt.id));
}

export function HubTargetDetails({ target, host }: { target: HubSwarmMeasurementTransfer; host: HubMeasurementHost }) {
  const fields = [
    ["Hub", target.hubOrigin], ["Run", target.runId], ["Workspace", target.workspaceId],
    ["Host", host.label + " (" + target.hostId + ")"], ["Worker", target.workerId],
    ["Schedule", target.scheduleId], ["Trigger", target.trigger],
    ["Revision", String(target.revision)], ["Experiment", target.experimentId],
    ["Expires", target.expiresMs <= 8_640_000_000_000_000 ? new Date(target.expiresMs).toISOString() : String(target.expiresMs)],
  ];
  return <View style={styles.details}>{fields.map(([label, value]) => (
    <View key={label} style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      <Text selectable style={styles.value}>{value}</Text>
    </View>
  ))}</View>;
}

export function HubMeasurementPicker({ workspaceId, host, localSupported = true, pairedSource, selectionKey, disabled, replacing, onAdd }: {
  workspaceId: string; host: HubMeasurementHost; localSupported?: boolean; pairedSource?: PairedHubSource; selectionKey?: string;
  disabled: boolean; replacing: boolean;
  onAdd: (transfer: HubSwarmMeasurementTransfer, paired?: ReviewedPairedHub) => void;
}) {
  const [paste, setPaste] = useState("");
  const [review, setReview] = useState<{ target: HubSwarmMeasurementTransfer; paired?: ReviewedPairedHub } | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const sequence = useRef(0);
  const input = useRef<TextInput>(null);
  const heading = useRef<View>(null);
  const expired = useHubMeasurementExpiry(review?.target.expiresMs);
  const problem = review ? review.paired
    ? expired ? "This transfer expired. Get a fresh transfer from Hub Research." :
      !review.paired.current() ? "The connection changed. Review the transfer again." : null
    : hubTargetError(review.target, workspaceId, localSupported ? host : undefined) : null;
  useLayoutEffect(() => {
    if (review) focusReview(heading.current);
  }, [review]);
  useLayoutEffect(() => {
    sequence.current++;
    setReview(null);
    setBusy(false);
    setError("");
    const unsubscribe = pairedSource?.subscribeConnectionStatus(state => {
      if (state.status === "connected") return;
      sequence.current++;
      setReview(value => value?.paired ? null : value);
      setBusy(false);
    });
    return () => { sequence.current++; unsubscribe?.(); };
  }, [pairedSource, workspaceId, host.id, localSupported, disabled, replacing, selectionKey]);
  const returnToInput = () => {
    sequence.current++;
    setReview(null);
    setBusy(false);
    setError("");
    requestAnimationFrame(() => input.current?.focus());
  };
  const verify = async (target: HubSwarmMeasurementTransfer, confirm?: ReviewedPairedHub) => {
    if (!pairedSource) return;
    const token = ++sequence.current;
    setBusy(true);
    setError("");
    try {
      const paired = await resolvePairedHub(pairedSource, host.id, workspaceId, target);
      if (sequence.current !== token) return;
      if (confirm) {
        if (!confirm.current() || paired.receipt.registrationId !== confirm.receipt.registrationId ||
            paired.receipt.binding !== confirm.receipt.binding || paired.receipt.baselineCommit !== confirm.receipt.baselineCommit ||
            paired.receipt.title !== confirm.receipt.title) {
          returnToInput();
          setError("The paired destination changed. Review the transfer again.");
          return;
        }
        onAdd(target, paired);
        setPaste("");
        setReview(null);
      } else setReview({ target, paired });
    } catch {
      if (sequence.current !== token) return;
      setReview(null);
      setError("Could not verify the paired destination. Check its connection and enable paired transfers on the destination’s one-use Hub schedule.");
    } finally {
      if (sequence.current === token) setBusy(false);
    }
  };
  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.title}>Hub Research measurement</Text>
    <Text style={styles.hint}>{replacing
      ? "Paste a new transfer from Hub Research to keep this step’s dependencies and review settings."
      : "Copy a transfer for an approved run from Hub Research. Review the exact target before adding it to this workflow."}</Text>
    {review ? <>
      <View ref={heading} accessible accessibilityRole="header" tabIndex={-1}>
        <Text style={styles.title}>Review Hub measurement</Text>
      </View>
      <HubTargetDetails target={review.target} host={review.paired ? { id: review.paired.host.serverId, label: review.paired.host.label } : host} />
      {review.paired ? <>
        <Text selectable style={styles.value}>Destination measurement: {review.paired.receipt.title}</Text>
        <Text selectable style={styles.value}>Frozen baseline: {review.paired.receipt.baselineCommit}</Text>
        <Text style={styles.hint}>This pins one attempt. Open Research on the destination and choose Keep to continue the workflow.</Text>
      </> : <Text style={styles.hint}>This pins one attempt. Keep the result in Research to continue the workflow.</Text>}
      <View style={styles.actions}>
        <Button title="Cancel transfer review" onPress={returnToInput} />
        <Button title={replacing ? "Replace reviewed measurement" : "Add reviewed measurement"} disabled={disabled || busy || expired || !!problem} onPress={() => {
          if (disabled || busy || review.target.expiresMs <= Date.now() || problem) return;
          if (review.paired) {
            if (review.paired.current()) void verify(review.target, review.paired);
            else setError("The connection changed. Review the transfer again.");
            return;
          }
          const issue = hubTargetError(review.target, workspaceId, localSupported ? host : undefined);
          if (issue) { setError(issue); return; }
          onAdd(review.target);
          setReview(null);
          setError("");
        }} />
      </View>
    </> : <>
      <TextInput ref={input} value={paste} editable={!disabled} maxLength={maxTransfer + 1}
        multiline autoCapitalize="none" autoCorrect={false} accessibilityLabel="Hub Research transfer"
        placeholder="Paste a Hub Research transfer" placeholderTextColor="#8f9baa" style={styles.input}
        onChangeText={value => { sequence.current++; setBusy(false); setPaste(value); setError(""); }} />
      <Button title="Review transfer" disabled={disabled || busy || !paste} onPress={() => {
        const target = parseHubTransfer(paste);
        if (!target) { setError("This is not a complete Hub Research transfer."); return; }
        if (target.hostId !== host.id && pairedSource) {
          if (target.expiresMs <= Date.now()) setError("This transfer expired. Get a fresh transfer from Hub Research.");
          else void verify(target);
          return;
        }
        const issue = hubTargetError(target, workspaceId, localSupported ? host : undefined);
        if (issue) { setError(issue); return; }
        setPaste("");
        setReview({ target });
        setError("");
      }} />
    </>}
    {busy ? <Text accessibilityLiveRegion="polite" style={styles.hint}>Checking paired destination…</Text> : null}
    {problem || error ? <Text accessibilityRole="alert" style={styles.error}>{problem || error}</Text> : null}
  </View>;
}

function Button({ title, disabled, onPress }: { title: string; disabled?: boolean; onPress: () => void }) {
  return <Pressable accessibilityRole="button" accessibilityState={{ disabled }} disabled={disabled} onPress={onPress}
    style={[styles.button, disabled && { opacity: 0.55 }]}>
    <Text style={styles.title}>{title}</Text>
  </Pressable>;
}

const styles = StyleSheet.create({
  card: { padding: 12, gap: 8, backgroundColor: "#202936", borderLeftWidth: 3, borderLeftColor: "#f1b24a", borderRadius: 8 },
  title: { color: "#f7f8fa", fontSize: 13, fontWeight: "700" },
  hint: { color: "#aab7c6", fontSize: 12, lineHeight: 18 },
  input: { color: "#f7f8fa", minHeight: 60, borderWidth: 1, borderRadius: 6, borderColor: "#465365", padding: 8 },
  details: { gap: 6 }, field: { gap: 2, minWidth: 0 },
  label: { color: "#ffd27e", fontSize: 11, fontWeight: "700" },
  value: { color: "#dce3eb", fontSize: 13, flexShrink: 1 },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  button: { minHeight: 42, justifyContent: "center", alignSelf: "flex-start", borderRadius: 6, paddingHorizontal: 12, backgroundColor: "#2a3544" },
  error: { fontSize: 12, color: "#ff9f9f" },
});
