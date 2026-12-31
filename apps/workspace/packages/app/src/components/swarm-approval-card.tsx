// Pilsner approval preview. Render the recorded grant, not the current draft.
import type { SwarmApproval, SwarmArtifact, SwarmEvaluation, SwarmNode } from "@getpaseo/protocol/swarm";
import { useState } from "react";
import { StyleSheet, Text, TextInput, View } from "react-native";
import { normalizeSwarmArtifactKinds } from "./swarm-dag-model";
import { SwarmButton } from "./swarm-node-controls";

const text = (value: unknown) => typeof value === "string" && value.trim() ? value : undefined;
const captions: Record<string, string> = {
  local: "Local", hostPool: "Host pool", selectedHosts: "Selected hosts", hub: "Hub",
  pairedHosts: "Paired hosts", remote: "Remote",
};
function scopeOf(approval: SwarmApproval) {
  try {
    const row: unknown = JSON.parse(approval.requestedScope);
    if (!row || typeof row !== "object") return null;
    const scope = row as Record<string, unknown>;
    const attemptId = text(scope.attemptId);
    const topology = text(scope.topology);
    const kind = text(scope.kind);
    const policyRevision = scope.policyRevision;
    if (scope.nodeId !== approval.nodeId || !attemptId || !topology || !kind ||
        typeof policyRevision !== "number" || !Number.isSafeInteger(policyRevision) || policyRevision < 1) return null;
    return {
      attemptId, topology, kind, policyRevision, agentId: text(scope.agentId), hostId: text(scope.hostId),
      experimentId: text(scope.experimentId), provider: text(scope.provider), prompt: text(scope.prompt),
      reservedCents: typeof scope.reservedCents === "number" && Number.isSafeInteger(scope.reservedCents) &&
        scope.reservedCents >= 0 ? scope.reservedCents : undefined,
    };
  } catch { return null; }
}

export function SwarmApprovalCard({ approval, node, artifacts, evaluations, writable, policyRevision, hideDecision, onDecide }: {
  approval: SwarmApproval;
  node?: SwarmNode;
  artifacts: SwarmArtifact[];
  evaluations: SwarmEvaluation[];
  writable: boolean;
  hideDecision?: boolean;
  policyRevision?: number;
  onDecide: (decision: "approved" | "rejected", reason: string) => Promise<boolean>;
}) {
  const [reason, setReason] = useState("");
  const [open, setOpen] = useState(approval.status === "pending");
  const scope = scopeOf(approval);
  const expires = new Date(approval.expiresAt);
  const knownExpiry = Number.isFinite(expires.getTime());
  const expired = knownExpiry && expires.getTime() <= Date.now();
  const target = node ? `${node.title} (${node.id})` : approval.nodeId;
  const pending = approval.status === "pending";
  const allowed = writable && pending && !expired && !!reason.trim() && new TextEncoder().encode(reason.trim()).length <= 2000;
  const sameAttempt = (item: { runId: string; nodeId: string; attemptId?: string | null }) =>
    !!scope && item.runId === approval.runId && item.nodeId === approval.nodeId && item.attemptId === scope.attemptId;
  const evidence = artifacts.filter(sameAttempt);
  const reviews = evaluations.filter(sameAttempt);
  const decide = async (decision: "approved" | "rejected") => {
    if (await onDecide(decision, reason.trim())) setReason("");
  };

  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.heading}>{approval.action === "dispatch" ? "Dispatch approval" : approval.action}: {node?.title ?? approval.nodeId}</Text>
    <Line label="Risk and status" value={`${approval.riskClass.toUpperCase()} / ${pending && expired ? "expired" : approval.status}`} />
    <SwarmButton title={open ? "Hide approval details" : "Review approval details"} label={`Approval details for ${target}`} expanded={open} onPress={() => setOpen(!open)} />
    {open ? <View style={styles.details}>
      <Line label="Node" value={target} />
      <Line label="Run" value={approval.runId} />
      <Line label="Approval" value={approval.id} />
      <Line label="Expires" value={knownExpiry ? expires.toISOString().replace("T", " ").replace(/\.\d{3}Z$/, " UTC") : "Unavailable"} />
      {scope ? <>
        <Line label="Attempt" value={scope.attemptId} />
        <Line label="Policy revision" value={String(scope.policyRevision)} />
        <Line label="Execution scope" value={`${captions[scope.topology] ?? scope.topology} / ${scope.kind}`} />
        <Line label="Target" value={scope.experimentId ? `Experiment ${scope.experimentId}` : scope.agentId ? `Agent ${scope.agentId}` : "No agent assigned"} />
        {scope.hostId ? <Line label="Host" value={scope.hostId} /> : null}
        {scope.provider ? <Line label="Provider" value={scope.provider} /> : null}
        {scope.reservedCents !== undefined ? <Line label="Reservation" value={`$${(scope.reservedCents / 100).toFixed(2)}`} /> : null}
        {scope.prompt ? <Line label="Recorded instructions" value={scope.prompt} /> : null}
        <Line label="Required evidence" value={normalizeSwarmArtifactKinds(node?.requiredArtifacts ?? []).join(", ") || "None listed"} />
        <Line label="Submitted evidence" value={evidence.map((item) => `${item.kind}: ${item.title}`).join("; ") || "None for this attempt"} />
        <Line label="Evaluations" value={reviews.map((item) => `${item.rubric}: ${item.overridden ? "overridden" : item.passed ? "passed" : item.blocking ? "blocking" : "failed"}`).join("; ") || "None for this attempt"} />
      </> : <Text style={styles.hint}>The host did not provide a readable scope for this request. Approval is unavailable.</Text>}
      {scope && pending && scope.policyRevision !== policyRevision ? <Text style={styles.hint}>The policy revision changed. This request cannot be approved.</Text> : null}
      {approval.actorId ? <Line label="Reviewed by" value={approval.actorId} /> : null}
      {approval.reason ? <Line label="Decision reason" value={approval.reason} /> : null}
      {pending && !expired && !hideDecision ? <>
        <Text style={styles.hint}>Decision reason</Text>
        <TextInput accessibilityLabel={`Approval decision reason for ${target}`} style={styles.input} value={reason} onChangeText={setReason} maxLength={2000} multiline />
        <View style={styles.buttons}>
          <SwarmButton title="Approve" label={`Approve ${target}`} disabled={!allowed || !knownExpiry || !scope || scope.policyRevision !== policyRevision} onPress={() => void decide("approved")} />
          <SwarmButton title="Reject" label={`Reject ${target}`} danger disabled={!allowed} onPress={() => void decide("rejected")} />
        </View>
      </> : null}
    </View> : null}
  </View>;
}

function Line({ label, value }: { label: string; value: string }) {
  return <View style={styles.line}><Text style={styles.hint}>{label}</Text><Text selectable style={styles.copy}>{value}</Text></View>;
}

const styles = StyleSheet.create({
  card: { backgroundColor: "#1b222c", padding: 12, borderRadius: 10, borderWidth: 1, borderColor: "#465365", gap: 8 },
  details: { gap: 9 },
  line: { gap: 2 },
  heading: { color: "#f7f8fa", fontSize: 13, fontWeight: "700" },
  hint: { color: "#abb8c8", fontSize: 12, lineHeight: 17 },
  copy: { color: "#eef1f6", fontSize: 13, lineHeight: 18 },
  buttons: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  input: { color: "#f7f8fa", borderWidth: 1, borderColor: "#68798f", borderRadius: 8, padding: 8, fontSize: 13, minHeight: 54, textAlignVertical: "top" },
});
