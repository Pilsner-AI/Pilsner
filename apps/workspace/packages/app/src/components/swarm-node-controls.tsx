import type { SwarmArtifactKind, SwarmAttempt, SwarmInspect, SwarmNode, SwarmNodeCommand, SwarmRun } from "@getpaseo/protocol/swarm";
import { type Ref, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import { focusReview } from "./swarm-review-focus";

import { canAssign, swarmArtifactKinds, type SwarmAgentOption } from "./swarm-dag-editor";
import { incomingAgentDispatchAttempt, ownerAgentRequestAttempt, ownerMeasurementDispatchAttempt, pairedDestinationLabel, pairedDispatchAttempt } from "./paired-swarm-dispatch";
import { measurementHostName, type MeasurementDestination } from "./swarm-measurement-picker";
import { HubTargetDetails, hubDispatchAttempt, useHubMeasurementExpiry, type HubMeasurementHost } from "./swarm-hub-measurement";
import { SwarmManagedApprovalField, useSwarmManagedApproval } from "./swarm-managed-approval";

type ScopedFields = "requestId" | "swarmId" | "runId" | "nodeId" | "attemptId" | "expectedRunRevision" | "expectedPolicyRevision" | "idempotencyKey";
type NodeAction<T = SwarmNodeCommand> = T extends unknown ? Omit<T, ScopedFields> : never;
type Props = {
  node: SwarmNode;
  run: SwarmRun;
  detail: SwarmInspect;
  writable: boolean;
  reviewAttemptId?: string;
  pairedRetry?: boolean;
  pairedDestination?: { serverId: string; hostname: string | null };
  measurementDestination?: MeasurementDestination & { sourceId: string };
  hubMeasurementHost?: HubMeasurementHost;
  agentDestination?: MeasurementDestination & { sourceId: string };
  agents?: SwarmAgentOption[];
  overrideSelection?: string | null;
  onSelectOverride?: (selection: string | null) => void;
  onReviewOverride?: (review: Extract<import("@getpaseo/protocol/swarm").SwarmAdminReview, { action: "override" }>) => Promise<string>;
  onCommand: (attempt: SwarmAttempt, action: NodeAction) => Promise<boolean>;
  onRetry: () => void;
};
const bytes = (value: string) => new TextEncoder().encode(value).length;
const labelFor = (value: string) => value.replaceAll("_", " ");

export function SwarmButton({ title, label, disabled, danger, pressed, expanded, large, buttonRef, testID, onPress }: {
  title: string; label?: string; disabled?: boolean; danger?: boolean; pressed?: boolean; expanded?: boolean; onPress: () => void;
  large?: boolean; buttonRef?: Ref<View>; testID?: string;
}) {
  return <Pressable ref={buttonRef} testID={testID} accessibilityRole="button" accessibilityLabel={label ?? title} accessibilityState={{ disabled, expanded }} aria-expanded={expanded} aria-pressed={pressed} disabled={disabled} onPress={onPress} style={[styles.button, large && styles.largeButton, danger && styles.danger, pressed && styles.picked, disabled && styles.disabled]}>
    <Text style={styles.buttonText}>{title}</Text>
  </Pressable>;
}

const shortId = (id: string) => id.length > 16 ? id.slice(0, 5) + "..." + id.slice(-8) : id;

export function SwarmNodeControls({ node, run, detail, writable, reviewAttemptId, pairedRetry = false, pairedDestination, measurementDestination, agentDestination, hubMeasurementHost, agents = [], overrideSelection, onSelectOverride, onReviewOverride, onCommand, onRetry }: Props) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(!!reviewAttemptId);
  const [form, setForm] = useState<"handoff" | "artifact" | "evaluation" | "override" | null>(null);
  const [kind, setKind] = useState<SwarmArtifactKind>("summary");
  const [title, setTitle] = useState("");
  const [content, setContent] = useState("");
  const [rubric, setRubric] = useState("");
  const [reason, setReason] = useState("");
  const [overrideForm, setOverrideForm] = useState<{ selection: string; evaluationId: string; reason: string } | null>(null);
  const [artifactId, setArtifactId] = useState("");
  const [transfer, setTransfer] = useState<{ attemptId: string; revision: number; agentId: string; reason: string } | null>(null);
  const attempts = detail.attempts.filter((item) => item.runId === run.id && item.nodeId === node.id && (!reviewAttemptId || item.id === reviewAttemptId)).sort((a, b) => b.attempt - a.attempt);
  const attempt = attempts[0];
  const artifacts = detail.artifacts.filter((item) => item.runId === run.id && item.nodeId === node.id && (!reviewAttemptId || item.attemptId === reviewAttemptId));
  const evaluations = detail.evaluations.filter((item) => item.runId === run.id && item.nodeId === node.id && (!reviewAttemptId || item.attemptId === reviewAttemptId));
  const hubPin = node.hubMeasurement;
  const hubExpired = useHubMeasurementExpiry(hubPin?.expiresMs);
  const pairedMeasurement = !!node.pairedMeasurement;
  const pairedAgent = node.pairedAgent;
  const incomingAgent = detail.incomingPairedAgent;
  const local = node.topology === "local" && !hubPin && !pairedMeasurement && !pairedAgent;
  const active = run.status === "running" || run.status === "queued";
  const queued = writable && active && local && attempt?.status === "queued";
  const review = writable && active && attempt?.status === "waiting_evidence";
  const experiment = node.kind === "experiment" && !!node.experimentId;
  const canDispatch = !incomingAgent && queued && (experiment || (!!node.agentId && canAssign(node)));
  const agentName = agents.find(agent => agent.id === node.agentId)?.title;
  const alternatives = detail.canReassign && canDispatch && node.agentId
    ? agents.filter(agent => agent.provider === node.provider && agent.id !== node.agentId) : [];
  const replacement = alternatives.find(agent => agent.id === transfer?.agentId);
  const choosing = transfer && transfer.attemptId === attempt?.id && transfer.revision === run.revision;
  const canHandoff = !incomingAgent && queued && !node.agentId && ["analysis", "coding", "testing", "review", "artifact", "evaluation"].includes(node.kind);
  const belongsToAttempt = (item: { attemptId?: string | null }) => !item.attemptId || item.attemptId === attempt?.id;
  const missing = node.requiredArtifacts.filter((required) => !artifacts.some((artifact) => belongsToAttempt(artifact) && artifact.kind === required));
  const blocked = evaluations.filter((item) => belongsToAttempt(item) && item.blocking && !item.passed && !item.overridden);
  const overrideScope = (evaluationId: string) => JSON.stringify([
    detail.swarm.workspaceId, detail.swarm.id, run.id, run.revision, detail.policyRevision, node.id, attempt?.id, evaluationId,
  ]);
  const overrideItem = expanded && form === "override" && review && overrideForm &&
    (overrideSelection === undefined || overrideSelection === overrideForm.selection)
    ? blocked.find((item) => item.canOverride !== false && item.id === overrideForm.evaluationId && overrideScope(item.id) === overrideForm.selection)
    : undefined;
  const overrideApproval = useSwarmManagedApproval(overrideItem?.approvalRequired === true && overrideForm
    ? JSON.stringify([overrideForm.selection, overrideForm.reason])
    : null);
  const cancelOverride = () => {
    overrideApproval.clear();
    setOverrideForm(null);
    if (overrideSelection === overrideForm?.selection) onSelectOverride?.(null);
  };
  const [retryChoice, setRetryChoice] = useState<string | null>(null);
  const [dispatchChoice, setDispatchChoice] = useState<string | null>(null);
  const [measurementChoice, setMeasurementChoice] = useState(false);
  const [hubChoice, setHubChoice] = useState<string | null>(null);
  const hubReviewHeading = useRef<View>(null);
  const hubReviewButton = useRef<View>(null);
  const hubAttempt = writable && !hubExpired ? hubDispatchAttempt(detail, run, node, hubMeasurementHost) : undefined;
  const hubScope = JSON.stringify([detail.swarm.workspaceId, detail.swarm.id, run.id, run.revision,
    detail.policyRevision, node.id, hubAttempt?.id, hubPin, node.experimentId, node.hostId]);
  const showingHubReview = !!hubAttempt && hubChoice === hubScope;
  useLayoutEffect(() => { setHubChoice(null); }, [hubScope]);
  useLayoutEffect(() => {
    if (showingHubReview) focusReview(hubReviewHeading.current);
  }, [showingHubReview]);
  const closeHubReview = () => {
    setHubChoice(null);
    focusReview(hubReviewButton.current);
  };
  const [agentChoice, setAgentChoice] = useState<string | null>(null);
  const [showAgentIdentifiers, setShowAgentIdentifiers] = useState(false);
  const agentReviewHeading = useRef<View>(null);
  const agentReviewButton = useRef<View>(null);
  const outgoingAgentAttempt = writable && agentDestination && pairedAgent?.registrationId === agentDestination.registrationId
    ? ownerAgentRequestAttempt(detail, run, node, agentDestination.sourceId, agentDestination.serverId) : undefined;
  const incomingAttempt = writable ? incomingAgentDispatchAttempt(detail, run, node) : undefined;
  const agentAttempt = outgoingAgentAttempt ?? incomingAttempt;
  const agentScope = JSON.stringify([detail.swarm.workspaceId, detail.swarm.id, run.id, run.revision, detail.policyRevision, node.id,
    agentAttempt?.id, agentDestination, pairedAgent, incomingAgent, node.agentId, node.provider, node.reservedCents, node.riskClass, node.prompt]);
  useLayoutEffect(() => { setAgentChoice(null); }, [agentScope]);
  const showingAgentReview = !!agentAttempt && agentChoice === agentScope;
  useLayoutEffect(() => {
    if (showingAgentReview) focusReview(agentReviewHeading.current);
    else setShowAgentIdentifiers(false);
  }, [showingAgentReview]);
  const closeAgentReview = () => {
    setAgentChoice(null);
    focusReview(agentReviewButton.current);
  };
  const agentStage = pairedAgent && attempt ? detail.pairedAgentStates?.find(state => state.attemptId === attempt.id)?.stage : undefined;
  const agentStatus = agentStage ? {
    starting: "Sending the request to the destination host.",
    running: "The destination owner dispatched this agent.",
    review: "The request needs review on the destination host.",
    unconfirmed: "The destination did not confirm the request. Check its status there before trying again.",
    canceling: "Waiting for the destination host to confirm the stop.",
    canceled: "The destination confirmed cancellation.",
    stopUnconfirmed: "The destination has not confirmed the stop. Check its status there.",
    completed: "The destination reported completion.",
    failed: "The destination reported a failed request.",
  }[agentStage] : undefined;
  const pairedAttempt = !writable && pairedDestination
    ? pairedDispatchAttempt(detail, run, node, pairedDestination.serverId) : undefined;
  const measurementAttempt = writable && measurementDestination && node.pairedMeasurement?.registrationId === measurementDestination.registrationId
    ? ownerMeasurementDispatchAttempt(detail, run, node, measurementDestination.sourceId, measurementDestination.serverId) : undefined;
  const measurementScope = JSON.stringify([measurementDestination?.sourceId, measurementDestination?.serverId,
    node.pairedMeasurement, detail.swarm.id, run.id, run.revision, detail.policyRevision, node.id, measurementAttempt?.id]);
  useLayoutEffect(() => { setMeasurementChoice(false); }, [measurementScope]);
  const destinationName = measurementDestination ? measurementHostName(measurementDestination) : `paired host (${node.hostId?.slice(-8) ?? "unavailable"})`;
  const measurement = pairedMeasurement && attempt
    ? detail.pairedMeasurementStates?.find(state => state.attemptId === attempt.id) : undefined;
  const destinationStatus = () => {
    switch (measurement?.stage) {
      case "starting": return "Contacting " + destinationName + ".";
      case "running": return "Measuring the pinned commit on " + destinationName + ".";
      case "review": return "Ready for review. Open Research on " + destinationName + " to keep or discard the result.";
      case "unconfirmed": return node.hubMeasurement && node.pairedMeasurement?.managed
        ? "Hub claim unconfirmed. Check the exact Hub run and the destination Research ledger. If there is no receipt, revoke the offer and stop this attempt. Do not retry this transfer."
        : "Connection interrupted. Checking the original attempt without starting another.";
      case "canceling": return "Workflow canceled. Waiting for " + destinationName + " to confirm the stop.";
      case "stopUnconfirmed": return "Workflow canceled. Check Research on " + destinationName + " to confirm the remote outcome.";
      case "canceled": return "Workflow canceled. No work remains active on " + destinationName + " for this attempt.";
      case "failed": return "Measurement did not complete on " + destinationName + ".";
      case "kept": {
        const result = `Kept on ${destinationName}: ${measurement.bytes.toLocaleString()} bytes.`;
        if (attempt.status !== "waiting_evidence") return result;
        if (missing.length) return result + " Submit the remaining artifacts here.";
        if (blocked.length) return result + " Resolve the blocking evaluation here.";
        return result + " Record the workflow evaluation here to continue.";
      }
      default:
        if (attempt?.status === "completed" || attempt?.status === "failed" || attempt?.status === "canceled") return "Destination: " + destinationName + ".";
        return `Pinned to ${destinationName}. When the measurement is ready, review it in Research on that host. Keep there to continue the workflow.`;
    }
  };
  const dispatchScope = JSON.stringify([pairedDestination?.serverId, detail.swarm.id, run.id, run.revision,
    detail.policyRevision, node.id, pairedAttempt?.id]);
  const retry = !hubPin && !pairedMeasurement && !pairedAgent && !incomingAgent && (writable || pairedRetry) && run.status === "running" && attempt?.status === "failed"
    && attempt.attempt < node.maxAttempts && (detail.retryableNodeIds?.includes(node.id) ?? writable);
  const retryScope = JSON.stringify([run.id, run.revision, detail.policyRevision, attempt?.id]);
  const validReason = bytes(reason.trim()) > 0 && bytes(reason.trim()) <= 2000;
  const action = async (command: NodeAction) => {
    if (!attempt || !writable || (reviewAttemptId &&
      command.action !== "submitArtifact" && command.action !== "decideEvaluation")) return;
    if (await onCommand(attempt, command)) {
      setTransfer(null);
      setOverrideForm(null);
      setForm(null);
      setReason("");
      setTitle("");
      setContent("");
      setRubric("");
    }
  };

  return <View style={styles.card}>
    <View style={styles.row}>
      <Text accessibilityRole="header" style={styles.heading}>{node.title}</Text>
      <Text style={styles.status}>{attempt ? labelFor(attempt.status) : "waiting for prerequisites"}</Text>
    </View>
    {!reviewAttemptId ? <>
    <Text style={styles.hint}>{node.riskClass.toUpperCase()} · {experiment ? "Experiment" : pairedAgent ? "Paired agent" : node.agentId ? agentName ?? (incomingAgent ? "Local agent" : node.agentId) : "Manual handoff"} · {attempt ? `Attempt ${attempt.attempt} of ${node.maxAttempts}` : `${node.maxAttempts} attempts allowed`}</Text>
    {experiment && !hubPin && !pairedMeasurement && attempt?.status === "running" ? <Text style={styles.hint}>Review the measurement in Experiments. Keep releases dependent nodes; Discard stops this attempt.</Text> : null}
    {hubPin && !pairedMeasurement ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
      {attempt?.status === "running" ? "Waiting for Research. Keep in Research to continue this workflow."
        : attempt?.status === "waiting_evidence" ? "Review the workflow evidence after Keep in Research."
        : attempt?.status === "completed" ? "Hub Research measurement completed."
        : attempt?.status === "failed" || attempt?.status === "canceled" ? "Check the original Hub run in Research. This pinned measurement cannot be retried or reassigned."
        : hubExpired ? "This Hub transfer expired. Get a fresh transfer from Hub Research."
        : hubAttempt ? "Ready to review and dispatch the pinned Hub measurement."
        : "Hub Research measurement is unavailable for dispatch. Check the saved host policy, local owner connection, and any pending approval."}
    </Text> : null}
    {pairedMeasurement ? <Text accessibilityLiveRegion="polite" style={styles.hint}>{destinationStatus()}</Text> : null}
    {pairedMeasurement && attempt?.status === "queued" && !measurementAttempt ? <Text style={styles.hint}>{measurementDestination
      ? "Waiting for dispatch eligibility. Check approval and the saved host policy."
      : "The pinned host registration is unavailable from this connection."}</Text> : null}
    {pairedAgent ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
      {agentStatus ?? (outgoingAgentAttempt ? "Ready to request work from the destination owner." : "Paired agent request unavailable. Check the saved policy and destination pairing.")}
    </Text> : null}
    {pairedAgent && agentStage === "completed" && attempt?.status === "waiting_evidence" ? <Text style={styles.copy}>Review the required evidence here before dependent steps can start.</Text> : null}
    {incomingAgent ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
      Incoming agent request. {incomingAttempt ? "Review the local instructions before dispatching." : attempt?.status === "queued" ? "Local dispatch is unavailable for this attempt." : ""}
    </Text> : null}
    {!local && !hubPin && !pairedMeasurement && !pairedAgent ? <Text style={styles.hint}>This host topology has no Swarm dispatch adapter.</Text> : null}
    {attempt?.failureReason ? <Text style={styles.hint}>{attempt.failureReason}</Text> : null}
    <View style={styles.row}>
      {canDispatch ? <SwarmButton title={experiment ? "Run experiment" : "Dispatch agent"} disabled={!!choosing} label={`Dispatch ${node.title}`} onPress={() => void action({ action: "dispatch" })} /> : null}
      {pairedAttempt && dispatchChoice !== dispatchScope ? <SwarmButton title={t("devices.pairedSwarm.run")}
        label={t("devices.pairedSwarm.runNamed", { title: node.title })} onPress={() => setDispatchChoice(dispatchScope)} /> : null}
      {measurementAttempt && !measurementChoice ? <SwarmButton title="Run paired measurement"
        label={`Run paired measurement ${node.title}`} onPress={() => setMeasurementChoice(true)} /> : null}
      {hubAttempt && !showingHubReview ? <SwarmButton title="Review Hub dispatch" label={`Review Hub dispatch for ${node.title}`}
        buttonRef={hubReviewButton} large onPress={() => setHubChoice(hubScope)} /> : null}
      {agentAttempt ? <SwarmButton title={showingAgentReview ? "Close review" : incomingAttempt ? "Review local dispatch" : "Review agent request"}
        label={showingAgentReview ? `Close review for ${node.title}` : incomingAttempt ? `Review local dispatch for ${node.title}` : `Request agent work for ${node.title}`}
        buttonRef={agentReviewButton} large expanded={showingAgentReview}
        onPress={() => showingAgentReview ? closeAgentReview() : setAgentChoice(agentScope)} /> : null}
      {alternatives.length ? <SwarmButton title={choosing ? "Cancel reassignment" : "Reassign agent"}
        label={choosing ? "Cancel reassignment" : `Reassign ${node.title}`} expanded={!!choosing}
        onPress={() => setTransfer(choosing ? null : { attemptId: attempt.id, revision: run.revision, agentId: "", reason: "" })} /> : null}
      {canHandoff ? <SwarmButton title="Record manual handoff" label={`Record manual handoff for ${node.title}`} onPress={() => { setExpanded(true); setForm("handoff"); }} /> : null}
      {retry && retryChoice !== retryScope ? <SwarmButton title="Retry node" label={`Retry ${node.title}`} onPress={() => setRetryChoice(retryScope)} /> : null}
      <SwarmButton title={expanded ? "Hide evidence" : "Review evidence"} label={`Review evidence for ${node.title}`} expanded={expanded} onPress={() => { cancelOverride(); setExpanded(!expanded); setForm(null); }} />
    </View>
    {showingHubReview && hubPin && hubMeasurementHost && node.hostId && node.experimentId ? <View style={styles.agentReview}>
      <View ref={hubReviewHeading} accessible accessibilityRole="header" tabIndex={-1}>
        <Text style={styles.heading}>Dispatch this Hub Research measurement?</Text>
      </View>
      <HubTargetDetails target={{ ...hubPin, hostId: node.hostId, experimentId: node.experimentId }} host={hubMeasurementHost} />
      <Text style={styles.hint}>This dispatches one attempt. Keep the result in Research to continue the workflow.</Text>
      <View style={styles.row}>
        <SwarmButton title="Cancel Hub dispatch" onPress={closeHubReview} />
        <SwarmButton title="Confirm Hub dispatch" onPress={() => {
          if (hubDispatchAttempt(detail, run, node, hubMeasurementHost)?.id !== hubAttempt.id) return;
          closeHubReview();
          void action({ action: "dispatch" });
        }} />
      </View>
    </View> : null}
    {agentAttempt && showingAgentReview ? <View style={styles.agentReview}>
      <View ref={agentReviewHeading} accessible accessibilityRole="header" tabIndex={-1}>
        <Text style={styles.heading}>{incomingAttempt ? "Dispatch this agent locally?" : "Send a request to the destination owner?"}</Text>
      </View>
      {outgoingAgentAttempt && agentDestination && pairedAgent ? <>
        <Text style={styles.copy}>Destination: {measurementHostName(agentDestination)}</Text>
        <Text style={styles.hint}>The destination owner must dispatch there. Work instructions and output stay on that host.</Text>
      </> : null}
      <Text style={styles.copy}>{node.title} ({node.kind}){incomingAttempt && agentName ? ` with ${agentName}` : ""}</Text>
      <Text style={styles.copy}>Provider: {node.provider} · {node.reservedCents} cents reserved</Text>
      <Text style={styles.hint}>Risk {node.riskClass.toUpperCase()}{node.riskClass === "r3" ? " requires independent approval." : ". The saved workflow policy determines approval requirements."}</Text>
      {incomingAttempt && incomingAgent ? <>
        <Text style={styles.copy}>Paired device: {shortId(incomingAgent.deviceId)}</Text>
        <Text style={styles.hint}>Reported host: {shortId(incomingAgent.sourceHostId)}. Verify the device in workspace access.</Text>
        <Text accessibilityRole="header" style={styles.heading}>Local instructions</Text>
        <Text selectable style={styles.localInstructions}>{node.prompt}</Text>
      </> : null}
      <SwarmButton title={showAgentIdentifiers ? "Hide exact identifiers" : "Show exact identifiers"} large expanded={showAgentIdentifiers}
        onPress={() => setShowAgentIdentifiers(!showAgentIdentifiers)} />
      {showAgentIdentifiers ? <View style={styles.identifiers}>
        {outgoingAgentAttempt && agentDestination && pairedAgent ? <>
          <Text selectable style={styles.hint}>Source host: {agentDestination.sourceId}</Text>
          <Text selectable style={styles.hint}>Destination host: {agentDestination.serverId}</Text>
          <Text selectable style={styles.hint}>Destination workspace: {pairedAgent.workspaceId}</Text>
          <Text selectable style={styles.hint}>Destination workflow: {pairedAgent.swarmId}</Text>
        </> : null}
        {incomingAttempt && incomingAgent ? <>
          <Text selectable style={styles.hint}>Paired device ID: {incomingAgent.deviceId}</Text>
          <Text selectable style={styles.hint}>Source-supplied host label: {incomingAgent.sourceHostId}</Text>
        </> : null}
        <Text selectable style={styles.hint}>Agent: {node.agentId}</Text>
      </View> : null}
      <View style={styles.row}>
        <SwarmButton title={incomingAttempt ? "Confirm local dispatch" : "Send agent request"} large onPress={() => {
          setAgentChoice(null);
          void onCommand(agentAttempt, { action: "dispatch" });
        }} />
        <SwarmButton title="Go back" large onPress={closeAgentReview} />
      </View>
    </View> : null}
    {pairedAttempt && pairedDestination && dispatchChoice === dispatchScope ? <View style={styles.evidence}>
      <Text style={styles.copy}>{t("devices.pairedSwarm.startPrompt", {
        title: node.title, attempt: pairedAttempt.attempt,
        host: pairedDestinationLabel(pairedDestination.hostname?.trim() || t("devices.pairedSwarm.host"), pairedDestination.serverId),
      })}</Text>
      <View style={styles.row}>
        <SwarmButton title={t("devices.pairedSwarm.confirmRun")} onPress={() => {
          setDispatchChoice(null);
          void onCommand(pairedAttempt, { action: "dispatch" });
        }} />
        <SwarmButton title={t("devices.pairedSwarm.leaveQueued")} onPress={() => setDispatchChoice(null)} />
      </View>
    </View> : null}
    {measurementAttempt && measurementChoice ? <View style={styles.evidence}>
      <Text style={styles.copy}>Start {node.title} on {destinationName}?</Text>
      <Text style={styles.hint}>Measure the pinned commit with no provider spend. {detail.swarm.evaluatorRequired
        ? "Keep the result there, then evaluate this step here."
        : "Keep the result there before the workflow continues."}</Text>
      <View style={styles.row}>
        <SwarmButton title="Confirm measurement on selected host" onPress={() => {
          setMeasurementChoice(false);
          void onCommand(measurementAttempt, { action: "dispatch" });
        }} />
        <SwarmButton title="Leave measurement queued" onPress={() => setMeasurementChoice(false)} />
      </View>
    </View> : null}
    {retry && retryChoice === retryScope ? <View style={styles.evidence}>
      <Text style={styles.copy}>Queue attempt {attempt.attempt + 1} of {node.maxAttempts} for {node.title}? Check the previous outcome before retrying. The host will apply the current approvals and budget.</Text>
      <View style={styles.row}>
        <SwarmButton title="Queue retry" label={`Confirm retry of ${node.title}`} onPress={() => { setRetryChoice(null); onRetry(); }} />
        <SwarmButton title="Go back" label={`Cancel retry of ${node.title}`} onPress={() => setRetryChoice(null)} />
      </View>
    </View> : null}
    {choosing && transfer && alternatives.length ? <View style={styles.evidence}>
      <Text accessibilityRole="header" style={styles.heading}>Reassign queued work</Text>
      <Text style={styles.hint}>This run only. The instructions, provider and cost estimate stay fixed. Any earlier approval must be renewed.</Text>
      <Text selectable style={styles.copy}>{node.prompt}</Text>
      <View style={styles.row}>{alternatives.map(agent => <SwarmButton key={agent.id} title={agent.title}
        label={`Choose ${agent.title} for reassignment`} pressed={transfer.agentId === agent.id}
        onPress={() => setTransfer({ ...transfer, agentId: agent.id })} />)}</View>
      {replacement ? <Text style={styles.copy}>{agentName ?? node.agentId} to {replacement.title} ({replacement.provider})</Text> : null}
      <Field label="Reassignment reason" value={transfer.reason}
        onChange={reason => setTransfer({ ...transfer, reason })} max={2000} multiline />
      <SwarmButton title="Confirm reassignment" disabled={!replacement || !transfer.reason.trim() || bytes(transfer.reason.trim()) > 2000}
        onPress={() => void action({ action: "reassign", agentId: transfer.agentId, reason: transfer.reason.trim() })} />
    </View> : null}
    </> : null}
    {missing.length > 0 ? <Text style={styles.hint}>Evidence still required: {missing.join(", ")}</Text> : null}
    {expanded ? <View style={styles.evidence}>
      <Text style={styles.hint}>{attempts.length ? attempts.map((item) => `#${item.attempt} ${labelFor(item.status)}`).join(" · ") : "No attempts yet."}</Text>
      {artifacts.map((item) => <View key={item.id} style={styles.record}>
        <SwarmButton title={`${item.kind}: ${item.title}`} expanded={artifactId === item.id} onPress={() => setArtifactId(artifactId === item.id ? "" : item.id)} />
        {artifactId === item.id ? <><Text selectable style={styles.hint}>{item.provenance} · {item.digest}</Text><Text selectable style={styles.copy}>{item.content ?? "This record has no saved content."}</Text></> : null}
      </View>)}
      {evaluations.map((item) => <View key={item.id} style={styles.record}>
        <Text style={styles.copy}>{item.rubric}: {item.overridden ? "Overridden" : item.passed ? "Passed" : item.blocking ? "Blocking" : "Failed"}</Text>
        {item.reason ? <Text style={styles.hint}>{item.reason}</Text> : null}
        {!reviewAttemptId && review && item.canOverride !== false && blocked.some((block) => block.id === item.id) ? <>
          <SwarmButton title="Override with reason" label={`Override ${item.rubric}`} expanded={overrideItem?.id === item.id} danger onPress={() => {
            cancelOverride();
            if (overrideItem?.id === item.id) { setForm(null); return; }
            const selection = overrideScope(item.id);
            onSelectOverride?.(selection);
            setOverrideForm({ selection, evaluationId: item.id, reason: "" });
            setForm("override");
          }} />
          {overrideItem?.id === item.id && overrideForm ? <>
            <Text style={styles.hint}>An administrator must explain this exception. Other blocking evaluations still need their own review.</Text>
            <Field label={`Override reason for ${item.rubric}`} value={overrideForm.reason} onChange={(reason) => {
              overrideApproval.clear();
              setOverrideForm({ ...overrideForm, reason });
            }} max={2000} multiline />
            {item.approvalRequired === true ? <SwarmManagedApprovalField
              label={`One-use approval for ${item.rubric}`} approval={overrideApproval}
              review={onReviewOverride && overrideForm.reason.trim() && bytes(overrideForm.reason.trim()) <= 2000 &&
                detail.policyRevision !== undefined ? () => onReviewOverride({ action: "override",
                  runId: run.id, evaluationId: item.id, reason: overrideForm.reason.trim(),
                  expectedRunRevision: run.revision, expectedPolicyRevision: detail.policyRevision!,
                }) : undefined}
              target={`Approve ${item.rubric} (${item.id}) for ${node.title}, attempt ${attempt?.attempt} (${attempt?.id}), run ${run.id} revision ${run.revision}, policy revision ${detail.policyRevision}.`} /> : null}
            <View style={styles.row}>
              <SwarmButton title="Record override" label={`Record override for ${item.rubric}`}
                disabled={!overrideForm.reason.trim() || bytes(overrideForm.reason.trim()) > 2000 || (item.approvalRequired === true && !overrideApproval.ready)}
                danger onPress={() => {
                  const approval = overrideApproval.take();
                  const reason = overrideForm.reason.trim();
                  if (!reason || bytes(reason) > 2000 || (item.approvalRequired === true && !approval)) return;
                  void action({ action: "override", evaluationId: item.id, reason,
                    ...(item.approvalRequired === true && approval ? { approval } : {}) });
                }} />
              <SwarmButton title="Cancel override" onPress={() => { cancelOverride(); setForm(null); }} />
            </View>
          </> : null}
        </> : null}
      </View>)}
      {review ? <View style={styles.row}>
        <SwarmButton title="Submit artifact" label={`Submit artifact for ${node.title}`} onPress={() => { cancelOverride(); setForm("artifact"); }} />
        <SwarmButton title="Record evaluation" label={`Record evaluation for ${node.title}`} onPress={() => { cancelOverride(); setForm("evaluation"); }} />
      </View> : null}
      {form === "handoff" && canHandoff ? <>
        <Text style={styles.hint}>Review the work before recording its handoff. Required evidence and evaluation remain open.</Text>
        <Field label="Handoff summary" value={content} onChange={setContent} max={4096} multiline />
        <SwarmButton title="Save handoff" disabled={!content.trim() || bytes(content.trim()) > 4096} onPress={() => void action({ action: "handoff", summary: content.trim() })} />
      </> : null}
      {form === "artifact" && review ? <>
        <View style={styles.row}>{swarmArtifactKinds.map((item) => <SwarmButton key={item} title={item} label={`Artifact kind ${item}`} pressed={item === kind} onPress={() => setKind(item)} />)}</View>
        <Field label="Artifact title" value={title} onChange={setTitle} max={256} />
        <Field label="Artifact content" value={content} onChange={setContent} max={16384} multiline />
        <SwarmButton title="Save artifact" disabled={!title.trim() || !content.trim() || bytes(title.trim()) > 256 || bytes(content) > 16384} onPress={() => void action({ action: "submitArtifact", kind, title: title.trim(), content })} />
      </> : null}
      {form === "evaluation" && review ? <>
        <Field label="Evaluation rubric" value={rubric} onChange={setRubric} max={256} />
        <Field label="Evaluation reason" value={reason} onChange={setReason} max={2000} multiline />
        <View style={styles.row}>{[true, false].map((passed) => <SwarmButton key={String(passed)} title={passed ? "Pass evaluation" : "Fail and block"} danger={!passed} disabled={!rubric.trim() || bytes(rubric.trim()) > 256 || !validReason} onPress={() => void action({ action: "decideEvaluation", rubric: rubric.trim(), passed, reason: reason.trim() })} />)}</View>
      </> : null}
    </View> : null}
  </View>;
}

function Field({ label, value, onChange, max, multiline }: { label: string; value: string; onChange: (text: string) => void; max: number; multiline?: boolean }) {
  return <View style={styles.field}>
    <Text style={styles.hint}>{label}</Text>
    <TextInput accessibilityLabel={label} value={value} onChangeText={onChange} maxLength={max} multiline={multiline} style={[styles.input, multiline && styles.multiline]} />
  </View>;
}

const styles = StyleSheet.create({
  card: { borderWidth: 1, borderColor: "#354152", borderRadius: 10, backgroundColor: "#1b222c", padding: 10, gap: 6 },
  row: { flexDirection: "row", alignItems: "center", flexWrap: "wrap", gap: 6 },
  heading: { color: "#f7f8fa", fontWeight: "700", fontSize: 13, flexShrink: 1 },
  status: { color: "#ffe0a5", backgroundColor: "#43321a", borderRadius: 8, paddingHorizontal: 7, paddingVertical: 3, fontSize: 11 },
  hint: { color: "#abb8c8", fontSize: 12, lineHeight: 17 },
  copy: { color: "#eef1f6", fontSize: 13, lineHeight: 19 },
  evidence: { gap: 8, borderTopWidth: 1, borderColor: "#354152", paddingTop: 8 },
  agentReview: { gap: 8, borderLeftWidth: 2, borderColor: "#f1b24a", backgroundColor: "#222c39", padding: 10, borderRadius: 6 },
  localInstructions: { color: "#eef1f6", fontSize: 13, lineHeight: 19, backgroundColor: "#1b222c", padding: 8, borderRadius: 6 },
  identifiers: { gap: 4 },
  record: { gap: 4 },
  field: { gap: 4 },
  input: { color: "#f7f8fa", borderWidth: 1, borderColor: "#68798f", borderRadius: 8, padding: 8, fontSize: 13 },
  multiline: { minHeight: 64, textAlignVertical: "top" },
  button: { alignSelf: "flex-start", maxWidth: "100%", backgroundColor: "#2a3544", paddingHorizontal: 8, paddingVertical: 8, borderRadius: 8, borderWidth: 1, borderColor: "transparent" },
  largeButton: { minHeight: 44, minWidth: 44, justifyContent: "center" },
  danger: { backgroundColor: "#4a2429" },
  picked: { borderColor: "#f1b24a", backgroundColor: "#43321a" },
  disabled: { opacity: 0.45 },
  buttonText: { color: "#f0f4f9", fontSize: 12, fontWeight: "600" },
});
