// Modified for Pilsner: visual swarm authoring and controls.
import type { DaemonClient } from "@getpaseo/client";
import type { AgentGraphMessage } from "@getpaseo/protocol/agent-graph";
import { SwarmNodeSchema, type SwarmApproval, type SwarmAttempt, type SwarmControlInput, type SwarmDefinition, type SwarmInspect, type SwarmNodeCommand, type SwarmPolicy } from "@getpaseo/protocol/swarm";
import { randomUUID } from "expo-crypto";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, Modal, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";

import { SwarmScheduleForm, swarmScheduleBinding, swarmScheduleKey } from "./schedules/swarm-schedule-form";
import { SwarmReviewComparison } from "./swarm-review-comparison";
import { SwarmChangeReview } from "./swarm-change-review";
import { checkReviewers, isChangeReview, matchesReviewPlan } from "./swarm-change-review-model";
import { SwarmApprovalCard } from "./swarm-approval-card";
import { handoffsUnavailable, PairedSwarmHandoffs } from "./paired-swarm-handoffs";
import { boundMeasurementGraph, incomingAgentDispatchAttempt, ownerAgentRequestAttempt, ownerMeasurementDispatchAttempt, pairedDestinationLabel, pairedDispatchAttempt, pairedRunOffer } from "./paired-swarm-dispatch";
import { hubDispatchAttempt, hubTargetError, useHubMeasurementExpiry } from "./swarm-hub-measurement";
import { SWARM_PARALLEL_LIMIT } from "./swarm-dag-model";
import { SwarmDagEditor, SwarmGraph, type SwarmAgentOption } from "./swarm-dag-editor";
import { SwarmButton, SwarmNodeControls } from "./swarm-node-controls";
import { measurementDestinations, measurementHostName, scopedAgentDestinations, type MeasurementDestination } from "./swarm-measurement-picker";
import { startSwarmGraphFeed, type GraphState } from "./swarm-graph-feed";
import { SwarmManagedApprovalField, useSwarmManagedApproval } from "./swarm-managed-approval";

type SwarmPanelProps = {
  client: DaemonClient | null;
  workspaceId: string;
  checkoutDirectory?: string | null;
  connected: boolean;
  visible: boolean;
  onClose: () => void;
  reviewTarget?: { subjectId: string; runId: string; kind: "swarmApproval" | "swarmEvidence" };
};

export function SwarmPanel({ client, workspaceId, checkoutDirectory, connected, visible, onClose, reviewTarget }: SwarmPanelProps) {
  const { t } = useTranslation();
  const [queueChoice, setQueueChoice] = useState<string | null>(null);
  const queueKeys = useRef(new Map<string, string>());
  const [access, setAccess] = useState<"checking" | "allowed" | "unavailable">("checking");
  const writeScope = useRef(0);
  const [swarms, setSwarms] = useState<SwarmDefinition[]>([]);
  const [selected, setSelected] = useState<SwarmDefinition | null>(null);
  const [copySource, setCopySource] = useState<SwarmDefinition | null>(null);
  const [editorRevision, setEditorRevision] = useState(0);
  const [editorDirty, setEditorDirty] = useState(false);
  const [reviewSetup, setReviewSetup] = useState(false);
  const [scheduleReview, setScheduleReview] = useState<string | null>(null);
  const source = copySource?.workspaceId === workspaceId ? copySource : null;
  const [detailState, setDetail] = useState<{
    client: DaemonClient; scope: string; epoch: number; detail: SwarmInspect; reviewEvidenceUnavailable?: boolean;
  } | null>(null);
  const [runChoice, setRunChoice] = useState<{ swarmId: string; runId: string } | null>(null);
  const [policyDraft, setPolicyDraft] = useState<{ scope: string; revision?: number; value: SwarmPolicy } | null>(null);
  const [overrideSelection, setOverrideSelection] = useState<string | null>(null);
  const [cancelRunId, setCancelRunId] = useState("");
  const [agents, setAgents] = useState<SwarmAgentOption[]>([]);
  const [recipientId, setRecipientId] = useState("");
  const reviewKind = reviewTarget?.kind;
  const selectedId = reviewTarget?.subjectId ?? (selected?.workspaceId === workspaceId ? selected.id : undefined);
  const requestedRun = reviewTarget?.runId ?? (runChoice?.swarmId === selectedId ? runChoice?.runId : undefined);
  const snapshotScope = JSON.stringify([workspaceId, selectedId, requestedRun, reviewKind]);
  // Keep the feed's scope and resume cursor across a transient disconnect.
  // Only a connected client may render the snapshot or issue a mutation.
  const scoped = detailState?.client === client && detailState?.scope === snapshotScope ? detailState.detail : null;
  const canView = !!client && connected && (!!reviewKind || access === "allowed");
  const info = client?.getLastServerInfoMessage();
  const paired = !!info && "pairedSwarm" in info && info.pairedSwarm === 1;
  const pairedRetry = paired && "pairedSwarmRetry" in info && info.pairedSwarmRetry === 1;
  const pairedDestination = paired && "pairedSwarmDispatch" in info && info.pairedSwarmDispatch === 1
    ? { serverId: info.serverId, hostname: info.hostname } : undefined;
  const placement = !paired && info && "pairedSwarmPlacement" in info && info.pairedSwarmPlacement === 1
    ? info : null;
  const managedPlacement = info?.managedSwarmDestinations !== undefined;
  const managedResearch = !paired && info?.managedResearchDestinations === 1;
  const measurementSourceId = !paired && (managedResearch || !managedPlacement && info?.pairedSwarmMeasurements === 1)
    ? info?.serverId : undefined;
  const hubMeasurementHost = !paired && info?.swarmHubMeasurements === 1
    ? { id: info.serverId, label: info.hostname?.trim() || "This host" } : undefined;
  const managedHub = !paired && info?.managedHubResearchSource === 1;
  const pairedHubSourceId = !paired && (managedHub || !managedPlacement && info?.pairedHubMeasurements === 1)
    ? info?.serverId : undefined;
  const agentSourceId = !paired && info?.pairedSwarmAgents === 1 &&
    (!managedPlacement || info.managedSwarmDestinations === 1) ? info.serverId : undefined;
  const placementSourceId = measurementSourceId ?? pairedHubSourceId ?? agentSourceId;
  const [measurementDirectory, setMeasurementDirectory] = useState<{
    client: DaemonClient; hostId: string; workspaceId: string; managed: boolean; epoch: number; hosts: MeasurementDestination[];
  } | null>(null);
  const measurementHosts = measurementDirectory && measurementDirectory.client === client && measurementDirectory.hostId === placementSourceId &&
    measurementDirectory.workspaceId === workspaceId && measurementDirectory.managed === managedPlacement &&
    measurementDirectory.epoch === writeScope.current && canView ? measurementDirectory.hosts : [];
  const [researchDirectory, setResearchDirectory] = useState<{
    client: DaemonClient; workspaceId: string; epoch: number; hosts: MeasurementDestination[];
  } | null>(null);
  const researchHosts = researchDirectory && researchDirectory.client === client &&
    researchDirectory.workspaceId === workspaceId && researchDirectory.epoch === writeScope.current && canView
    ? researchDirectory.hosts : [];
  const allPlacementHosts = [...measurementHosts, ...researchHosts];
  const detail = canView && detailState?.epoch === writeScope.current ? scoped : null;
  const offer = pairedRunOffer(detail, paired && info.pairedSwarmRunCreation === 1 ? pairedDestination?.serverId : undefined);
  const selectedRun = scoped ? requestedRun ? scoped.runs.find((run) => run.id === requestedRun) : scoped.runs[0] : undefined;
  const runId = selectedRun?.id;
  const runReady = !!scoped;
  const policyScope = JSON.stringify([info?.serverId, workspaceId, selectedId]);
  const policy = policyDraft?.scope === policyScope ? policyDraft.value : detail?.policy;
  const graphScope = JSON.stringify([workspaceId, selectedId, runId]);
  const [graph, setGraph] = useState<{ client: DaemonClient; scope: string; state: GraphState } | null>(null);
  const graphFeed = useRef<ReturnType<typeof startSwarmGraphFeed> | null>(null);
  const [messageBody, setMessageBody] = useState("");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [writing, setWriting] = useState(false);
  const writable = connected && !writing && detail?.policyRevision !== undefined;
  const canEndRun = writable && !!selectedRun && ["queued", "running", "paused"].includes(selectedRun.status);
  const hasLiveRun = detail?.runs.some((run) => ["queued", "running", "paused"].includes(run.status)) ?? false;
  const requiredProviders = [...new Set(selected?.nodes.flatMap((node) => node.provider ? [node.provider] : []) ?? [])];
  const providerChoices = [...new Set([...requiredProviders, ...(policy?.providerAllowlist ?? []), ...agents.map((a) => a.provider)])].sort();
  const missingProviders = requiredProviders.filter((name) => !detail?.policy.providerAllowlist.includes(name));
  const canEditPolicy = writable && !paired && !hasLiveRun && !detail?.incomingPairedAgent && detail?.canManagePolicy !== false;
  const policyApprovalRequired = detail?.policyApprovalRequired === true;
  const hasPolicyEdits = policyDraft?.scope === policyScope;
  const canSavePolicy = canEditPolicy && hasPolicyEdits && policyDraft.revision === detail?.policyRevision;
  const changeReview = !!selected && isChangeReview(selected);
  const reviewLock = info?.swarmReviewLock === 1;
  const reviewBlocked = changeReview && (!reviewLock || !checkoutDirectory || !detail || !selected ||
    !matchesReviewPlan(selected, detail.swarm) || detail.policy.networkAllowed || detail.policy.externalDestinations.length > 0 ||
    detail.policyRevision === undefined || detailState?.reviewEvidenceUnavailable);
  const reviewEpoch = useRef(0);
  useLayoutEffect(() => () => { reviewEpoch.current++; }, [
    client, visible, connected, checkoutDirectory, snapshotScope, selectedRun?.id, selectedRun?.revision, detail?.policyRevision,
  ]);
  const scheduleSupported = !paired && !reviewKind && !changeReview && info?.swarmSchedules === 1;
  const scheduleBinding = scheduleSupported && detail && detail.swarm.id === selectedId
    ? swarmScheduleBinding(detail, info.serverId, workspaceId) : null;
  const scheduleKey = scheduleBinding ? swarmScheduleKey(scheduleBinding) : null;
  const canSchedule = visible && canView && !!scheduleKey && !source && !editorDirty && !hasPolicyEdits && !saving && !writing;
  const currentSchedule = useRef<string | null>(null);
  useLayoutEffect(() => {
    currentSchedule.current = canSchedule ? scheduleKey : null;
    return () => { currentSchedule.current = null; };
  }, [canSchedule, scheduleKey, client]);
  useLayoutEffect(() => { setScheduleReview(null); }, [client, connected, visible, workspaceId, selectedId, scheduleKey]);
  const policyApproval = useSwarmManagedApproval(visible && canSavePolicy && policyApprovalRequired
    ? JSON.stringify([policyScope, snapshotScope, writeScope.current, runId, selectedRun?.revision, detail?.policyRevision, policyDraft.value])
    : null);
  const onDestination = placement && policy?.hostAllowlist.includes(placement.serverId);
  const assignedSteps = placement ? selected?.nodes.filter(node => node.hostId === placement.serverId) ?? [] : [];
  const blockedByPlacement = !!placement && assignedSteps.length > 0 && !onDestination;
  const measurementNodes = selectedId ? selected?.nodes.filter(node => node.pairedMeasurement && !node.hubMeasurement) ?? [] : [];
  const hubNode = (detail?.swarm.nodes ?? (selectedId ? selected?.nodes : undefined))?.find(node => node.hubMeasurement);
  const hubPin = hubNode?.hubMeasurement;
  const hubStarted = !!hubNode && !!detail?.attempts.some(attempt =>
    attempt.nodeId === hubNode.id && (attempt.startedAt || ["running", "waiting_evidence", "completed"].includes(attempt.status)));
  const hubExpired = useHubMeasurementExpiry(hubStarted ? undefined : hubPin?.expiresMs);
  const hubProblem = !hubStarted && hubNode && hubPin
    ? hubNode.pairedMeasurement
      ? !pairedHubSourceId || hubNode.hostId === pairedHubSourceId || !!hubNode.pairedMeasurement.managed !== managedHub
        ? "Open this workflow on its supported source host."
        : !managedHub && !measurementHosts.some(host => host.serverId === hubNode.hostId && host.registrationId === hubNode.pairedMeasurement?.registrationId)
          ? "The pinned Hub destination registration is unavailable from this connection." : null
      : hubTargetError({ ...hubPin, hostId: hubNode.hostId }, workspaceId, hubMeasurementHost) : null;
  const hubRequiredHostIds = hubNode?.pairedMeasurement
    ? [pairedHubSourceId, hubNode.hostId].filter((id): id is string => !!id)
    : hubMeasurementHost ? [hubMeasurementHost.id] : [];
  const missingHubHost = hubRequiredHostIds.some(id => !detail?.policy.hostAllowlist.includes(id));
  const blockedByHubMeasurement = !!hubNode && (hubStarted || !!hubProblem || hubExpired || missingHubHost || !writable);
  const agentNodes = selectedId ? selected?.nodes.filter(node => node.pairedAgent) ?? [] : [];
  const agentHostIds = [...new Set([agentSourceId, ...agentNodes.map(node => node.hostId)].filter((id): id is string => !!id))];
  const missingAgentDestinations = agentNodes.some(node =>
    !measurementHosts.some(host => host.serverId === node.hostId && host.registrationId === node.pairedAgent?.registrationId));
  const blockedByAgents = agentNodes.length > 0 && (!agentSourceId || !writable || missingAgentDestinations ||
    agentHostIds.some(id => !detail?.policy.hostAllowlist.includes(id)));
  const offerNode = (detail?.canOfferPairedAgent === true && detail.swarm.nodes.length === 1) ? detail.swarm.nodes[0] : undefined;
  const offerAllowed = !!offerNode?.provider && !!info?.serverId && detail?.canManagePolicy === true;
  const measurementHostIds = [...new Set([measurementSourceId, ...measurementNodes.map(node => node.hostId)].filter((id): id is string => !!id))];
  const missingMeasurementHosts = measurementHostIds.filter(id => !detail?.policy.hostAllowlist.includes(id));
  const unavailableMeasurement = measurementNodes.some(node =>
    Boolean(node.pairedMeasurement?.managed) !== managedResearch ||
    !(managedResearch ? researchHosts : measurementHosts).some(host =>
      host.serverId === node.hostId && host.registrationId === node.pairedMeasurement?.registrationId));
  const blockedByMeasurements = measurementNodes.length > 0 &&
    (!measurementSourceId || missingMeasurementHosts.length > 0 || unavailableMeasurement);
  const measurementLabel = (id: string) => measurementHostName({ serverId: id,
    label: id === placementSourceId ? info?.hostname?.trim() || "This host" : allPlacementHosts.find(host => host.serverId === id)?.label ?? "Paired host" });
  const writeLock = useRef(false);
  const inspectBusy = useRef(new Set<string>());
  const reviewRefresh = useRef(0);
  const [error, setError] = useState<string | null>(null);
  const [reviewUnavailable, setReviewUnavailable] = useState(false);

  useLayoutEffect(() => {
    setAccess("checking");
    setReviewSetup(false);
    setQueueChoice(null);
    setOverrideSelection(null);
    setReviewUnavailable(false);
    setError(null);
    setSaving(false);
    setWriting(false);
    writeLock.current = false;
    return () => { writeScope.current += 1; };
  }, [client, connected, visible, workspaceId, checkoutDirectory, reviewKind, reviewTarget?.subjectId, reviewTarget?.runId]);

  useEffect(() => {
    if (reviewKind || !visible || !client || !canView || !managedResearch || !measurementSourceId) return;
    let current = true;
    let pending = false;
    const epoch = writeScope.current;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const reply = await client.listManagedResearchDestinations(workspaceId);
        const hosts = scopedAgentDestinations(reply.items, measurementSourceId);
        if (current && epoch === writeScope.current) setResearchDirectory({ client, workspaceId, epoch, hosts });
      } catch {
        if (current && epoch === writeScope.current) setResearchDirectory(null);
      } finally { pending = false; }
    };
    void refresh();
    const timer = setInterval(refresh, 5000);
    return () => { current = false; clearInterval(timer); };
  }, [client, canView, visible, workspaceId, managedResearch, measurementSourceId, reviewKind]);

  useEffect(() => {
    if (reviewKind || !visible || !client || !canView || !placementSourceId) return;
    if ((managedResearch || managedHub) && !agentSourceId && info?.pairedSwarmMeasurements !== 1) return;
    let current = true;
    let pending = false;
    const epoch = writeScope.current;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      try {
        const hosts = managedPlacement
          ? scopedAgentDestinations((await client.listSwarmDestinations(workspaceId)).items, placementSourceId)
          : measurementDestinations(await client.listHosts(), placementSourceId);
        if (current && epoch === writeScope.current) setMeasurementDirectory({
          client, hostId: placementSourceId, workspaceId, managed: managedPlacement, epoch, hosts,
        });
      } catch {
        if (current && epoch === writeScope.current) setMeasurementDirectory(null);
      } finally { pending = false; }
    };
    refresh();
    const timer = setInterval(refresh, 5000);
    return () => { current = false; clearInterval(timer); };
  }, [client, canView, visible, workspaceId, managedPlacement, managedResearch, managedHub, info?.pairedSwarmMeasurements,
    agentSourceId, placementSourceId, selectedId, reviewKind]);

  useLayoutEffect(() => {
    setQueueChoice(null);
  }, [offer?.key, snapshotScope]);

  useEffect(() => {
    if (reviewKind || !visible || !client || !connected) return;
    let current = true;
    setLoading(true);
    setError(null);
    setAgents([]);
    void client.listSwarms(workspaceId).then(({ swarms }) => {
      if (!current) return;
      const scopedSwarms = swarms.filter((swarm) => swarm.workspaceId === workspaceId);
      setSwarms(scopedSwarms);
      setAccess("allowed");
      setSelected((value) => scopedSwarms.find((swarm) => swarm.id === value?.id) ?? scopedSwarms[0] ?? null);
    }).catch((caught) => {
      if (current) {
        setAccess("unavailable");
        setError(caught instanceof Error ? caught.message : "Could not load swarms");
      }
    }).finally(() => { if (current) setLoading(false); });
    void client.fetchAgents({ filter: { workspaceId }, page: { limit: 200 } }).then(({ entries }) => {
      if (!current) return;
      setAgents(entries.flatMap(({ agent }) => agent.workspaceId === workspaceId && !agent.archivedAt ? [{
        id: agent.id, title: agent.title || agent.id, provider: agent.provider,
      }] : []));
    }).catch(() => { if (current) setAgents([]); });
    return () => { current = false; };
  }, [client, connected, visible, workspaceId, checkoutDirectory, reviewKind]);

  const matchesDetail = useCallback((result: SwarmInspect) => {
    if (result.swarm.id !== selectedId || result.swarm.workspaceId !== workspaceId) return false;
    if (reviewKind) return result.runId === requestedRun &&
      result.runs.some((run) => run.id === requestedRun && run.swarmId === selectedId);
    return !requestedRun || result.runId === undefined || result.runId === requestedRun;
  }, [requestedRun, selectedId, workspaceId, reviewKind]);

  const invalidateReviewEvidence = useCallback((epoch: number) => {
    if (reviewKind) {
      setDetail(null);
      setReviewUnavailable(true);
      return;
    }
    setDetail((previous) => previous?.client === client && previous?.scope === snapshotScope &&
      previous.epoch === epoch ? { ...previous, reviewEvidenceUnavailable: true } : previous);
  }, [client, reviewKind, snapshotScope]);

  const readDetail = useCallback(async () => {
    if (!client || !canView || !selectedId) return;
    const generation = writeScope.current;
    // A poll that started before a scoped write must not restore a stale review.
    reviewRefresh.current += 1;
    const result = await client.inspectSwarm(selectedId, undefined, requestedRun).catch((caught: unknown) => {
      if (generation === writeScope.current) invalidateReviewEvidence(generation);
      throw caught;
    });
    if (generation !== writeScope.current) return;
    if (!matchesDetail(result)) {
      invalidateReviewEvidence(generation);
      return;
    }
    setReviewUnavailable(false);
    setDetail({ client, scope: snapshotScope, epoch: generation, detail: result });
  }, [client, canView, requestedRun, selectedId, snapshotScope, matchesDetail, invalidateReviewEvidence]);

  useEffect(() => {
    if (!visible || !client || !canView || !selectedId) return;
    let current = true;
    const generation = writeScope.current;
    async function refresh(initial: boolean) {
      if (!client || !selectedId || inspectBusy.current.has(snapshotScope) || writeLock.current) return;
      inspectBusy.current.add(snapshotScope);
      const refreshId = reviewRefresh.current;
      const isCurrent = () => current && generation === writeScope.current &&
        reviewRefresh.current === refreshId && !writeLock.current;
      try {
        const result = await client.inspectSwarm(selectedId, undefined, requestedRun);
        if (!isCurrent()) return;
        if (matchesDetail(result)) {
          setReviewUnavailable(false);
          setDetail({ client, scope: snapshotScope, epoch: generation, detail: result });
        } else {
          invalidateReviewEvidence(generation);
        }
      } catch (caught) {
        if (!isCurrent()) return;
        invalidateReviewEvidence(generation);
        if (!reviewKind && (initial || paired)) {
          setError(caught instanceof Error ? caught.message : "Could not inspect swarm");
          if (paired) {
            setAccess("unavailable");
            setDetail(null);
            setSwarms([]);
          }
        }
      } finally {
        inspectBusy.current.delete(snapshotScope);
      }
    }
    void refresh(true);
    const timer = setInterval(() => void refresh(false), 2500);
    return () => { current = false; clearInterval(timer); };
  }, [client, canView, selectedId, requestedRun, snapshotScope, visible, workspaceId, paired, matchesDetail, reviewKind, invalidateReviewEvidence]);

  useEffect(() => {
    setCancelRunId("");
    setRecipientId("");
    setMessageBody("");
  }, [graphScope]);

  useEffect(() => {
    if (reviewKind || !visible || !client || !selected || !runReady || paired) return;
    const feed = startSwarmGraphFeed(client, { workspaceId, runId }, (state) =>
      setGraph({ client, scope: graphScope, state }),
    );
    graphFeed.current = feed;
    return () => {
      graphFeed.current = null;
      feed.stop();
    };
  }, [client, visible, graphScope, runId, workspaceId, selected?.id, runReady, paired, reviewKind]);
  const graphState = visible && canView && runReady && graph?.client === client && graph.scope === graphScope ? graph.state : null;
  const graphMessages = graphState?.messages ?? [];

  const create = useCallback(async (definition: SwarmDefinition) => {
    if (!client || !canView) throw new Error("Swarm access is unavailable.");
    const generation = writeScope.current;
    setSaving(true);
    setError(null);
    try {
      const result = await client.createSwarm(definition);
      if (generation !== writeScope.current || result.swarm.workspaceId !== workspaceId) return;
      if (definition.nodes.some(node => {
        const pin = node.pairedMeasurement;
        if (!pin) return false;
        const saved = result.swarm.nodes.find(item => item.id === node.id);
        return saved?.pairedMeasurement?.workspaceId !== pin.workspaceId || saved.pairedMeasurement.registrationId !== pin.registrationId ||
          saved.pairedMeasurement.binding !== pin.binding || saved.topology !== node.topology || saved.hostId !== node.hostId ||
          saved.experimentId !== node.experimentId || saved.riskClass !== node.riskClass;
      })) throw new Error("The source did not confirm the pinned measurements. Check the saved swarm before trying again.");
      if (definition.nodes.some(node => {
        const pin = node.pairedAgent;
        if (!pin) return false;
        const saved = result.swarm.nodes.find(item => item.id === node.id);
        return saved?.pairedAgent?.workspaceId !== pin.workspaceId || saved.pairedAgent.registrationId !== pin.registrationId ||
          saved.pairedAgent.swarmId !== pin.swarmId || saved.pairedAgent.binding !== pin.binding ||
          saved.topology !== node.topology || saved.hostId !== node.hostId || saved.agentId !== node.agentId ||
          saved.provider !== node.provider || saved.riskClass !== node.riskClass || saved.kind !== node.kind ||
          saved.reservedCents !== node.reservedCents || saved.maxAttempts !== 1 ||
          saved.prompt != null || saved.experimentId != null || saved.pairedMeasurement != null;
      })) throw new Error("The source did not confirm the pinned agent placement. Check the saved swarm before trying again.");
      if (definition.nodes.some(node => {
        const pin = node.hubMeasurement;
        if (!pin) return false;
        const saved = result.swarm.nodes.find(item => item.id === node.id);
        const savedPin = saved?.hubMeasurement;
        return !saved || !savedPin || !SwarmNodeSchema.safeParse(saved).success ||
          saved.hostId !== node.hostId || saved.experimentId !== node.experimentId ||
          saved.riskClass !== node.riskClass || !!saved.pairedMeasurement !== !!node.pairedMeasurement ||
          (Object.keys(pin) as (keyof typeof pin)[]).some(key => savedPin[key] !== pin[key]);
      })) throw new Error("The host did not confirm the exact Hub Research target. Inspect the saved swarm before trying again.");
      setSwarms((current) => [result.swarm, ...current]);
      setSelected(result.swarm);
      setCopySource(null);
      setEditorRevision((revision) => revision + 1);
    } finally {
      if (generation === writeScope.current) setSaving(false);
    }
  }, [client, canView, workspaceId]);

  const write = async (operation: () => Promise<unknown>, managedApprovalError?: string) => {
    if (!canView || writeLock.current) return false;
    const generation = writeScope.current;
    writeLock.current = true;
    setWriting(true);
    setError(null);
    try {
      await operation();
      if (generation !== writeScope.current) return false;
      await readDetail();
      return generation === writeScope.current;
    } catch (caught) {
      if (generation !== writeScope.current) return false;
      setError(managedApprovalError ?? (caught instanceof Error ? caught.message : "Could not update swarm"));
      try { await readDetail(); } catch { /* Preserve the original error. */ }
      return false;
    } finally {
      if (generation === writeScope.current) { writeLock.current = false; setWriting(false); }
    }
  };

  const queuePaired = async () => {
    if (!client || !writable || !offer || offer.key !== queueChoice || writeLock.current) return;
    setQueueChoice(null);
    const requestId = randomUUID();
    const idempotencyKey = queueKeys.current.get(offer.key) ?? randomUUID();
    if (queueKeys.current.size >= 32) queueKeys.current.delete(queueKeys.current.keys().next().value ?? "");
    queueKeys.current.set(offer.key, idempotencyKey);
    let created: string | undefined;
    const accepted = await write(async () => {
      const result = await client.controlSwarm({ ...offer.fields, requestId, idempotencyKey });
      if (!result.runId || !offer.accepts(result, requestId)) {
        throw new Error("The host did not confirm the new run. Check run history before trying again.");
      }
      created = result.runId;
    });
    if (accepted && created) {
      queueKeys.current.delete(offer.key);
      setRunChoice({ swarmId: offer.graph.id, runId: created });
    }
  };

  const control = async (action: SwarmControlInput["action"], nodeId?: string) => {
    if (!client || !connected || !selectedId || !runReady || (action !== "run" && (!selectedRun || !writable))) return;
    if (action === "pause" && selectedRun?.status !== "running") return;
    if (action === "run" && (reviewBlocked || paired || detail?.incomingPairedAgent || blockedByPlacement || blockedByMeasurements || blockedByAgents || blockedByHubMeasurement ||
      (measurementNodes.length > 0 && !writable) || policyDraft?.scope === policyScope || hasLiveRun || missingProviders.length)) return;
    if (action === "retry" && (!nodeId || detail?.swarm.nodes.some(node => node.id === nodeId && !!node.hubMeasurement) || selectedRun?.status !== "running" ||
      (paired && !pairedRetry) || !(detail?.retryableNodeIds?.includes(nodeId) ?? !paired))) return;
    const accepted = await write(async () => {
      if (action === "run" && selected && isChangeReview(selected)) {
        const epoch = reviewEpoch.current;
        await checkReviewers(client, selected, checkoutDirectory);
        if (epoch !== reviewEpoch.current) throw new Error("The selected review changed. Check the current plan.");
      }
      const result = await client.controlSwarm({
        swarmId: selectedId, action, nodeId,
        runId: action === "run" ? undefined : selectedRun?.id,
        expectedRunRevision: action === "run" ? undefined : selectedRun?.revision,
        expectedPolicyRevision: detail?.policyRevision,
        idempotencyKey: randomUUID(),
      });
      if (!result.accepted) throw new Error("This action was not accepted for the selected run.");
      if (action === "retry" && (result.swarmId !== selectedId || result.runId !== selectedRun?.id ||
        result.policyRevision !== detail?.policyRevision || (result.revision ?? 0) <= (selectedRun?.revision ?? 0))) {
        throw new Error("Retry was not confirmed for this run. Review the latest attempt before trying again.");
      }
    });
    if (accepted && action === "run") setRunChoice(null);
    if (accepted && (action === "cancel" || action === "emergencyStop")) setCancelRunId("");
  };

  const scopedRun = reviewKind && detail && selectedRun ? selectedRun : undefined;
  const reviewLive = scopedRun?.status === "running";
  const independentApproval = detail?.swarm.ownerId === "local-owner";
  const pendingApprovals = reviewKind === "swarmApproval" && reviewLive && detail ? detail.approvals.filter(
    (item) => item.runId === scopedRun?.id && item.status === "pending" && Date.parse(item.expiresAt) > Date.now(),
  ) : [];
  const evidenceSteps = reviewKind === "swarmEvidence" && reviewLive && detail ? detail.swarm.nodes.flatMap((node) => {
    const attempt = detail.attempts.reduce<SwarmAttempt | undefined>((latest, item) =>
      item.runId === scopedRun?.id && item.nodeId === node.id && (!latest || item.attempt > latest.attempt) ? item : latest,
    undefined);
    return attempt?.status === "waiting_evidence" ? [{ node, attempt }] : [];
  }) : [];

  const decideApproval = async (approval: SwarmApproval, decision: "approved" | "rejected", reason: string) => {
    if (!client || !selectedId || !selectedRun || !writable || approval.runId !== selectedRun.id || !reason || new TextEncoder().encode(reason).length > 2000) return false;
    if (reviewKind && (reviewKind !== "swarmApproval" || paired || independentApproval ||
      !pendingApprovals.some((item) => item.id === approval.id))) return false;
    return write(() => client.decideSwarmApproval({
      approvalId: approval.id, decision, reason, swarmId: selectedId, runId: selectedRun.id,
      nodeId: approval.nodeId, expectedRunRevision: selectedRun.revision,
      expectedPolicyRevision: detail?.policyRevision, idempotencyKey: randomUUID(),
    }));
  };

  const savePolicy = async () => {
    const approval = policyApproval.take();
    if (!client || !visible || !selectedId || !canSavePolicy || (policyApprovalRequired && !approval)) return;
    const expectedRevision = policyDraft.revision;
    if (expectedRevision === undefined) return;
    if (await write(async () => {
      const saved = await client.updateSwarmPolicy({
        swarmId: selectedId, policy: policyDraft.value, expectedPolicyRevision: expectedRevision,
        ...(policyApprovalRequired && approval ? { approval } : {}),
      });
      const sameList = (actual: string[], expected: string[]) => {
        const items = new Set(actual);
        return actual.length === expected.length && items.size === expected.length && expected.every(id => items.has(id));
      };
      if (saved.swarmId !== selectedId || !!saved.policy.allowParentReview !== !!policyDraft.value.allowParentReview ||
          !!saved.policy.allowPairedRunCreation !== !!policyDraft.value.allowPairedRunCreation ||
          !!saved.policy.allowPairedDraftCreation !== !!policyDraft.value.allowPairedDraftCreation ||
          !!saved.policy.allowPairedAgentRequests !== !!policyDraft.value.allowPairedAgentRequests ||
          !sameList(saved.policy.hostAllowlist, policyDraft.value.hostAllowlist) ||
          !sameList(saved.policy.providerAllowlist, policyDraft.value.providerAllowlist) ||
          !sameList(saved.policy.externalDestinations, policyDraft.value.externalDestinations) ||
          saved.policy.networkAllowed !== policyDraft.value.networkAllowed ||
          saved.policy.requireTwoPersonR3 !== policyDraft.value.requireTwoPersonR3 ||
          ((policyApprovalRequired || placement || hubNode || measurementNodes.length > 0 || agentNodes.length > 0 || offerNode || saved.policy.allowPairedAgentRequests) && saved.policyRevision !== expectedRevision + 1)) {
        throw new Error("The host did not confirm these guardrails. Refresh the policy before starting a run.");
      }
    }, policyApprovalRequired ? "Could not confirm the policy update. Review the current policy before using another approval." : undefined)) setPolicyDraft(null);
  };
  const editPolicy = (change: Partial<SwarmPolicy>) => {
    if (!policy || !canEditPolicy) return;
    policyApproval.clear();
    setPolicyDraft((current) => ({
      scope: policyScope,
      revision: current?.scope === policyScope ? current.revision : detail?.policyRevision,
      value: { ...policy, ...change },
    }));
  };

  const handoffTargets = detail?.swarm.nodes.filter(node => !node.hubMeasurement && !node.pairedMeasurement && !node.pairedAgent && !detail.incomingPairedAgent).map((node) => ({
    id: node.agentId ?? node.id,
    label: node.agentId ? agents.find((agent) => agent.id === node.agentId)?.title ?? node.title : `${node.title} (manual)`,
  })).filter((item, index, list) => list.findIndex((target) => target.id === item.id) === index) ?? [];
  const sendGraphMessage = useCallback(async () => {
    if (!client || !connected || !detail || !runReady || !messageBody.trim()) return;
    const recipient = detail.swarm.nodes.some((node) => !node.hubMeasurement && !node.pairedMeasurement && !node.pairedAgent && !detail.incomingPairedAgent &&
      (node.agentId ?? node.id) === recipientId) ? recipientId : "";
    if (!recipient) return;
    const message: AgentGraphMessage = { id: `graph_${randomUUID()}`, workspaceId, runId: selectedRun?.id, senderId: "local-owner", recipientId: recipient, body: messageBody.trim(), idempotencyKey: `graph_${randomUUID()}`, createdAt: new Date().toISOString() };
    const feed = graphFeed.current;
    const generation = writeScope.current;
    try {
      const result = await client.sendAgentGraphMessage(message);
      if (generation === writeScope.current && graphFeed.current === feed) {
        feed?.sent(result.message);
        setMessageBody("");
      }
    }
    catch (caught) {
      if (generation === writeScope.current && graphFeed.current === feed) {
        setError(caught instanceof Error ? caught.message : "Could not send handoff");
      }
    }
  }, [client, connected, detail, messageBody, recipientId, runReady, selectedRun?.id, workspaceId]);

  const close = () => {
    policyApproval.clear();
    setOverrideSelection(null);
    onClose();
  };

  return (
    <Modal visible={visible} transparent animationType="fade" onRequestClose={close}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal>
          <View style={styles.header}>
            <View style={styles.headerCopy}><Text style={styles.eyebrow}>SWARMS</Text>
              <Text style={styles.title}>{reviewKind === "swarmApproval" ? "Review Swarm approvals" :
                reviewKind === "swarmEvidence" ? "Review Swarm evidence" : "Coordinate agent work"}</Text>
              {!reviewKind ? <Text style={styles.subtitle}>Visual DAG control for this workspace</Text> : null}
            </View>
            <Pressable onPress={close} style={styles.close} accessibilityRole="button" accessibilityLabel="Close swarm panel"><Text style={styles.closeText}>×</Text></Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.content}>
            {!connected ? <Text style={styles.notice}>{reviewKind ? "Reconnect to review this Swarm run." : "Reconnect to manage swarms."}</Text> : null}
            {error ? <Text style={styles.error}>{error}</Text> : null}
            {reviewKind ? <>
              {connected && reviewUnavailable ? <Text style={styles.notice} accessibilityLiveRegion="polite">This Swarm run is no longer available for review.</Text> : null}
              {connected && client && !detail && !reviewUnavailable ? <ActivityIndicator color="#f1b24a" /> : null}
              {detail && scopedRun ? <View style={styles.subpanel}>
                <Text style={styles.sectionTitle}>{detail.swarm.title}</Text>
                <Text selectable style={styles.hint}>Run {scopedRun.id} · {scopedRun.status} · revision {scopedRun.revision}</Text>
                {reviewKind === "swarmApproval" ? <>
                  {!pendingApprovals.length ? <Text style={styles.notice} accessibilityLiveRegion="polite">No approvals are pending for this Swarm run.</Text> : null}
                  {pendingApprovals.length && independentApproval ? <Text style={styles.notice}>An independent reviewer must decide these approvals. You own this Swarm.</Text> : null}
                  {pendingApprovals.map((approval) => (
                    <SwarmApprovalCard key={JSON.stringify([snapshotScope, approval.id])} approval={approval}
                      node={detail.swarm.nodes.find((node) => node.id === approval.nodeId)}
                      artifacts={detail.artifacts} evaluations={detail.evaluations} hideDecision={independentApproval || paired}
                      writable={writable && !paired && !independentApproval} policyRevision={detail.policyRevision}
                      onDecide={(decision, reason) => decideApproval(approval, decision, reason)} />
                  ))}
                </> : <>
                  {visible && !paired ? <SwarmReviewComparison key={JSON.stringify([info?.serverId, snapshotScope, scopedRun.id])}
                    detail={detail} workspaceId={workspaceId} runId={scopedRun.id} /> : null}
                  {!evidenceSteps.length ? <Text style={styles.notice} accessibilityLiveRegion="polite">No evidence is pending for this Swarm run.</Text> : null}
                  {evidenceSteps.map(({ node, attempt }) => (
                    <SwarmNodeControls key={JSON.stringify([snapshotScope, attempt.id])} node={node} run={scopedRun} detail={detail}
                      reviewAttemptId={attempt.id} writable={writable && !paired} onRetry={() => {}}
                      onCommand={(subject, action) => {
                        if (!client || !visible || !writable || paired || detail.policyRevision === undefined ||
                          subject.id !== attempt.id || subject.runId !== scopedRun.id || subject.nodeId !== node.id ||
                          (action.action !== "submitArtifact" && action.action !== "decideEvaluation")) return Promise.resolve(false);
                        const command: SwarmNodeCommand = { ...action, swarmId: detail.swarm.id, runId: scopedRun.id, nodeId: node.id,
                          attemptId: attempt.id, expectedRunRevision: scopedRun.revision, expectedPolicyRevision: detail.policyRevision,
                          idempotencyKey: randomUUID() };
                        return write(async () => {
                          const result = await client.commandSwarmNode(command);
                          if (!result.accepted || result.swarmId !== command.swarmId || result.runId !== command.runId ||
                            result.nodeId !== command.nodeId || result.attemptId !== command.attemptId ||
                            result.policyRevision !== command.expectedPolicyRevision || result.revision <= command.expectedRunRevision) {
                            throw new Error("The host did not confirm this attempt. Review its status before trying again.");
                          }
                        });
                      }}
                    />
                  ))}
                </>}
              </View> : null}
            </> : <>
            {loading ? <ActivityIndicator color="#f1b24a" /> : null}
            {access === "unavailable" && connected ? <Text style={styles.notice}>Swarms are unavailable on this connection. Ask the workspace owner to grant access.</Text> : null}
            {canView && paired ? <Text style={styles.hint}>Paired device: inspect runs, pause, resume, cancel or stop.{pairedRetry ? " Retry eligible failed steps here." : ""}{pairedDestination ? " Start approved source measurements here." : ""} Manage the workflow on its host.</Text> : null}
            {canView && visible && !paired && checkoutDirectory && client && info?.serverId && reviewLock ? (
              reviewSetup ? <SwarmChangeReview key={JSON.stringify([workspaceId, info.serverId, checkoutDirectory])}
                client={client} workspaceId={workspaceId} cwd={checkoutDirectory}
                onCancel={() => setReviewSetup(false)}
                onSaved={saved => {
                  setSwarms(current => [saved, ...current.filter(item => item.id !== saved.id)]);
                  setSelected(saved);
                  setRunChoice(null);
                  setReviewSetup(false);
                }} /> :
              <SwarmButton title="Prepare two reviews" disabled={editorDirty || saving || writing}
                onPress={() => setReviewSetup(true)} />
            ) : null}
            <View style={!canView || paired || reviewSetup ? { display: "none" } : undefined}>
            <SwarmDagEditor
              key={JSON.stringify([workspaceId, editorRevision])}
              workspaceId={workspaceId}
              agents={agents}
              source={source}
              connected={canView}
              saving={saving}
              onSave={create}
              onDraftChange={setEditorDirty}
              hubMeasurementHost={visible && canView ? hubMeasurementHost : undefined}
              pairedHubSource={visible && canView && pairedHubSourceId && client ? client : undefined}
              pairedHubHost={visible && canView && pairedHubSourceId ? { id: pairedHubSourceId, label: info?.hostname?.trim() || "This host" } : undefined}
              hubSelectionKey={selectedId}
              canOfferAgent={visible && canView && !paired && (info?.managedSwarmOffers === 1 ||
                (!managedPlacement && !!agentSourceId))}
              measurementSource={visible && canView && client && measurementSourceId
                ? { client, serverId: measurementSourceId, hosts: managedResearch ? researchHosts : measurementHosts,
                    readScopedHosts: managedResearch ? async () => scopedAgentDestinations(
                      (await client.listManagedResearchDestinations(workspaceId)).items, measurementSourceId) : undefined }
                : undefined}
              agentSource={visible && canView && client && agentSourceId && (!managedPlacement || measurementHosts.length > 0)
                ? { client, serverId: agentSourceId, hosts: measurementHosts, readScopedHosts: managedPlacement
                  ? async () => scopedAgentDestinations((await client.listSwarmDestinations(workspaceId)).items, agentSourceId)
                  : undefined } : undefined}
              onCancelCopy={() => {
                setCopySource(null);
                setEditorRevision((revision) => revision + 1);
              }}
            />
            </View>
            {!reviewSetup && canView && swarms.length ? <ScrollView horizontal contentContainerStyle={styles.swarmTabs}>{swarms.map((swarm) => <Pressable key={swarm.id} onPress={() => setSelected(swarm)} style={[styles.swarmTab, selected?.id === swarm.id && styles.swarmTabSelected]}><Text style={styles.swarmTabText}>{swarm.title}</Text></Pressable>)}</ScrollView> : null}
            {!reviewSetup && canView && selected && selectedId ? <View style={styles.graphCard}>
              {reviewBlocked && !paired ? <Text style={styles.notice}>
                {!reviewLock ? "Use a host that supports pinned reviews and connect as its local owner." :
                  !selected.readOnlyReview ? "This earlier plan has no pinned reviewer models. Prepare a new review to run it." :
                  "Check the saved review and workspace connection. Turn off network access and remove external destinations before launching."}
              </Text> : null}
              {changeReview && !paired ? <Text selectable style={styles.hint}>
                {selected.nodes[0]?.prompt}{"\n"}Review the provider policy, then choose Run and dispatch each step separately. If interrupted, check run history before starting again.
              </Text> : null}
              <View style={styles.graphHeader}>
                <View><Text style={styles.sectionTitle}>{selected.title}</Text><Text style={styles.hint}>{selected.nodes.length} nodes · evaluator {selected.evaluatorRequired ? "required" : "optional"} · {selectedRun?.status ?? "draft"}</Text></View>
                <View style={styles.controlRow}>
                  {!paired && !detail?.incomingPairedAgent ? <SwarmButton title="Run" disabled={!connected || writing || reviewBlocked || !runReady || hasLiveRun || blockedByPlacement || blockedByMeasurements || blockedByAgents || blockedByHubMeasurement || (measurementNodes.length > 0 && !writable) || missingProviders.length > 0 || policyDraft?.scope === policyScope} onPress={() => void control("run")} /> : null}
                  {scheduleBinding ? <SwarmButton title="Schedule Swarm" testID="swarm-schedule-open" expanded={scheduleReview !== null}
                    disabled={!canSchedule} onPress={() => setScheduleReview(scheduleReview ? null : scheduleKey)} /> : null}
                  <SwarmButton title="Pause" disabled={!writable || selectedRun?.status !== "running"} onPress={() => void control("pause")} />
                  <SwarmButton title="Resume" disabled={!writable || selectedRun?.status !== "paused"} onPress={() => void control("resume")} />
                  <SwarmButton title="Cancel run" disabled={!canEndRun} expanded={!!runId && cancelRunId === runId} onPress={() => setCancelRunId(cancelRunId === runId ? "" : runId ?? "")} />
                  <SwarmButton title="Emergency stop" danger disabled={!canEndRun} onPress={() => void control("emergencyStop")} />
                </View>
              </View>
              {!paired && changeReview ? <Text style={styles.hint}>
                Pinned reviews run manually. Prepare a new review to use different reviewers or rerun failed work.
              </Text> : null}
              {!paired && !reviewKind && info && !changeReview && !scheduleSupported ? <Text style={styles.hint}>
                Swarm scheduling is unavailable on this connection. Use an updated host and connect as its local owner to schedule.
              </Text> : null}
              {scheduleBinding && (editorDirty || hasPolicyEdits) ? <Text style={styles.hint}>
                Save or discard pending edits before scheduling the saved Swarm.
              </Text> : null}
              {client && scheduleBinding && scheduleReview === scheduleKey ? <SwarmScheduleForm
                client={client}
                binding={scheduleBinding}
                title={detail?.swarm.title ?? selected.title}
                hostLabel={info?.hostname?.trim() || "This host"}
                disabled={!canSchedule}
                isCurrent={() => currentSchedule.current === scheduleReview}
                onClose={() => setScheduleReview(null)}
              /> : null}
              {offer && pairedDestination ? <View style={styles.subpanel}>
                {queueChoice === offer.key ? <>
                  <Text accessibilityRole="header" style={styles.sectionTitle}>{t("devices.pairedSwarm.queuePrompt", {
                    title: offer.graph.title, revision: offer.fields.expectedPolicyRevision,
                    host: pairedDestinationLabel(pairedDestination.hostname?.trim() || t("devices.pairedSwarm.host"), pairedDestination.serverId),
                  })}</Text>
                  <SwarmGraph nodes={offer.graph.nodes} />
                  <View style={styles.controlRow}>
                    <SwarmButton title={t("devices.pairedSwarm.confirmQueue")} disabled={!writable} onPress={() => void queuePaired()} />
                    <SwarmButton title={t("devices.pairedSwarm.dismissQueue")} onPress={() => setQueueChoice(null)} />
                  </View>
                </> : <SwarmButton title={t("devices.pairedSwarm.queueRun")} disabled={!writable} onPress={() => setQueueChoice(offer.key)} />}
              </View> : null}
              {canEndRun ? <Text style={styles.hint}>Emergency stop sends a cancellation request immediately. Check active work separately before taking further action.</Text> : null}
              {canEndRun && runId && cancelRunId === runId ? <View style={styles.subpanel}>
                <Text accessibilityRole="header" style={styles.sectionTitle}>Cancel this run?</Text>
                <Text style={styles.hint}>Cancel prevents new work from starting in this run. It does not undo work already done.</Text>
                <View style={styles.controlRow}>
                  <SwarmButton title="Keep run" onPress={() => setCancelRunId("")} />
                  <SwarmButton title="Confirm cancellation" danger onPress={() => void control("cancel")} />
                </View>
              </View> : null}
              {detail?.runs.length ? <View style={styles.subpanel}>
                <Text style={styles.sectionTitle}>Run history</Text>
                <View style={styles.controlRow}>{detail.runs.map((run) => <SwarmButton key={run.id} title={`${run.status} · ${run.createdAt.slice(0, 16)}`} label={`Select Swarm run ${run.id}`} pressed={run.id === runId} disabled={writing} onPress={() => setRunChoice({ swarmId: selected.id, runId: run.id })} />)}</View>
                {selectedRun ? <Text selectable style={styles.hint}>Run {selectedRun.id} · revision {selectedRun.revision}</Text> : null}
              </View> : null}
              {selectedRun ? <View style={styles.metrics}><Text style={styles.metric}>⏱ {Math.round(selectedRun.spentSeconds / 60)}m / {Math.round(selected.budget.wallClockSeconds / 60)}m</Text><Text style={styles.metric}>$ {(selectedRun.spentCents / 100).toFixed(2)} / $ {(selected.budget.providerBudgetCents / 100).toFixed(2)}</Text><Text style={styles.metric}>Parallel {selectedRun.activeChildren}/{Math.min(selected.budget.maxParallel, SWARM_PARALLEL_LIMIT)}</Text></View> : null}
              <SwarmGraph nodes={detail?.swarm.nodes ?? selected.nodes} />
              {paired && info.pairedSwarmHandoffs === 1 && client && detail && selectedRun ?
                <PairedSwarmHandoffs client={client} detail={detail} run={selectedRun} disabled={writing}
                  onUnavailable={() => {
                    setDetail(null);
                    setError(handoffsUnavailable);
                  }} /> : null}
              {!paired && !detail?.incomingPairedAgent ? <View style={styles.controlRow}>
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={`Copy ${selected.title} to the editor`}
                  disabled={saving || !!source}
                  accessibilityState={{ disabled: saving || !!source }}
                  onPress={() => {
                    setCopySource(selected);
                    setEditorRevision((revision) => revision + 1);
                  }}
                  style={[styles.smallButton, (saving || !!source) && styles.disabled]}
                >
                  <Text style={styles.smallText}>Copy to editor</Text>
                </Pressable>
              </View> : null}
              {policy ? <View style={styles.subpanel}>
                <Text style={styles.sectionTitle}>Policy guardrails · revision {detail?.policyRevision ?? "unavailable"}</Text>
                {hasLiveRun ? <Text style={styles.hint}>Guardrails are fixed until this run ends.</Text> : null}
                {detail?.parentReviewVersion === 1 ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Parent agent review</Text>
                  <Text style={styles.hint}>A parent can approve or reject a direct child's pending local analysis or review step. The provider and cost stay fixed. Higher-risk requests still go to people.</Text>
                  {selected.autoApproveThrough > 0 ?
                    <Text style={styles.notice}>This workflow already approves R0 and R1 automatically. To send R1 requests to the parent, copy it to the editor and set Automatic approval through R0.</Text> :
                    <Text style={styles.hint}>R0 runs automatically. For R1, assign the child and start a fresh turn for its parent in the same trusted workspace.</Text>}
                  {policy.networkAllowed || policy.externalDestinations.length > 0 ?
                    <Text style={styles.notice}>Parent review is unavailable while network access or external destinations are allowed.</Text> : null}
                  <SwarmButton title={policy.allowParentReview ? "Turn off parent review" : "Allow parent review"}
                    pressed={!!policy.allowParentReview}
                    disabled={!canEditPolicy || (!policy.allowParentReview && (policy.networkAllowed || policy.externalDestinations.length > 0))}
                    onPress={() => editPolicy({ allowParentReview: !policy.allowParentReview })} />
                  {detail.canManagePolicy === false ? <Text style={styles.hint}>Only workspace administrators can change this policy.</Text> : null}
                </View> : null}
                {placement ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Paired experiment starts</Text>
                  <Text selectable style={styles.hint}>{placement.hostname?.trim() || "This host"} · {placement.serverId}</Text>
                  <Text style={styles.hint}>Allow this host, save the policy, then add or reattach a source measurement from Research. Paired editors can start that queued step here. This does not grant access to a device.</Text>
                  {assignedSteps.length ? <Text style={blockedByPlacement ? styles.notice : styles.hint}>
                    {blockedByPlacement ? "Blocked until this host is allowed" : "Assigned here"}: {assignedSteps.map(n => n.title).join(", ")}
                  </Text> : null}
                  <SwarmButton title={onDestination ? "Remove this host" : "Allow this host"}
                    disabled={!canEditPolicy || detail?.canManagePolicy !== true} pressed={!!onDestination}
                    onPress={() => editPolicy({ hostAllowlist: onDestination
                      ? policy.hostAllowlist.filter(id => id !== placement.serverId)
                      : [...policy.hostAllowlist, placement.serverId],
                      ...(onDestination && policy.allowPairedRunCreation ? { allowPairedRunCreation: false } : {}),
                      ...(onDestination && policy.allowPairedDraftCreation ? { allowPairedDraftCreation: false } : {}) })} />
                  {placement.pairedSwarmRunCreation === 1 && (policy.allowPairedRunCreation || boundMeasurementGraph(selected, placement.serverId)) ? <>
                    <Text style={styles.hint}>Paired editors can queue a new run of this measurement workflow. Each measurement still needs a separate confirmation. Removing this host also turns off queueing.</Text>
                    <SwarmButton title={policy.allowPairedRunCreation ? "Turn off paired run creation" : "Allow paired run creation"}
                      disabled={!canEditPolicy || detail?.canManagePolicy !== true || (!policy.allowPairedRunCreation && !onDestination)}
                      pressed={!!policy.allowPairedRunCreation}
                      onPress={() => editPolicy({ allowPairedRunCreation: !policy.allowPairedRunCreation })} />
                  </> : null}
                  {detail?.canOfferPairedDraft === true || policy.allowPairedDraftCreation ? <>
                    <Text style={styles.hint}>Paired workspace editors can review this measurement and save a named Swarm draft. Drafts do not inherit this policy or start a run.</Text>
                    <SwarmButton title={policy.allowPairedDraftCreation ? "Turn off paired draft creation" : "Allow paired draft creation"}
                      disabled={!canEditPolicy || detail?.canManagePolicy !== true || (!policy.allowPairedDraftCreation && !onDestination)}
                      pressed={!!policy.allowPairedDraftCreation}
                      onPress={() => editPolicy({ allowPairedDraftCreation: !policy.allowPairedDraftCreation })} />
                  </> : null}
                </View> : null}
                {!paired && hubNode ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>{hubNode.pairedMeasurement ? "Hosts for Hub Research" : "Host for Hub Research"}</Text>
                  <Text style={styles.hint}>{hubStarted
                    ? "This dispatch is tied to one attempt. To run again, copy the workflow and replace the Hub transfer."
                    : hubNode.pairedMeasurement
                      ? "Allow the source and the pinned destination, then save the policy before starting. The Hub target stays fixed."
                      : "Allow the pinned local host and save the policy before starting. The Hub target stays fixed."}</Text>
                  {hubProblem ? <Text style={styles.notice}>{hubProblem}</Text> : null}
                  {hubRequiredHostIds.map(id => <Text key={id} selectable style={styles.hint}>
                    {id === info?.serverId ? info.hostname?.trim() || "This host" : measurementHosts.find(host => host.serverId === id)?.label ?? "Paired host"} · {id}: {policy.hostAllowlist.includes(id) ? "allowed" : "not allowed"}
                  </Text>)}
                  {hubRequiredHostIds.length ? <SwarmButton title={hubNode.pairedMeasurement ? "Allow Hub measurement hosts" : "Allow Hub measurement host"}
                    disabled={hubStarted || !canEditPolicy || detail?.canManagePolicy !== true || !!hubProblem ||
                      hubRequiredHostIds.every(id => policy.hostAllowlist.includes(id))}
                    onPress={() => editPolicy({ hostAllowlist: [...new Set([...policy.hostAllowlist, ...hubRequiredHostIds])] })} /> : null}
                </View> : null}
                {!paired && measurementNodes.length > 0 ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Hosts for paired measurements</Text>
                  <Text style={styles.hint}>Allow this source and every pinned destination, then save the policy before running. This does not change device grants.</Text>
                  {measurementHostIds.map(id => <Text key={id} style={styles.hint}>
                    {measurementLabel(id)}: {policy.hostAllowlist.includes(id) ? "allowed" : "not allowed"}
                  </Text>)}
                  {!measurementSourceId ? <Text style={styles.notice}>Open this swarm on its source host to run paired measurements.</Text> : null}
                  <SwarmButton title="Allow workflow hosts" disabled={!canEditPolicy || !measurementSourceId || measurementHostIds.every(id => policy.hostAllowlist.includes(id))}
                    onPress={() => editPolicy({ hostAllowlist: [...new Set([...policy.hostAllowlist, ...measurementHostIds])] })} />
                </View> : null}
                {!paired && (offerNode || policy.allowPairedAgentRequests) ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Offer this agent workflow</Text>
                  <Text style={styles.hint}>A paired source can request this fixed workflow. The local owner still reviews and dispatches each request. Instructions and output stay here.</Text>
                  {offerNode ? <Text style={styles.hint}>{offerNode.title} · Agent {offerNode.agentId} · {offerNode.provider} · {offerNode.riskClass.toUpperCase()} · {offerNode.reservedCents}¢ reserved on {info?.hostname || info?.serverId}</Text> : null}
                  <SwarmButton title={policy.allowPairedAgentRequests ? "Stop offering agent workflow" : "Allow paired agent requests"}
                    disabled={!canEditPolicy || detail?.canManagePolicy !== true || (!policy.allowPairedAgentRequests && !offerAllowed)}
                    pressed={!!policy.allowPairedAgentRequests}
                    onPress={() => {
                      if (policy.allowPairedAgentRequests) editPolicy({ allowPairedAgentRequests: false });
                      else if (offerAllowed && info?.serverId && offerNode?.provider) editPolicy({
                        allowPairedAgentRequests: true,
                        hostAllowlist: [...new Set([...policy.hostAllowlist, info.serverId])],
                        providerAllowlist: [...new Set([...policy.providerAllowlist, offerNode.provider])],
                      });
                    }} />
                </View> : null}
                {!paired && agentNodes.length > 0 ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Hosts for paired agent requests</Text>
                  <Text style={styles.hint}>Allow the source, each pinned destination and the named providers before starting. Requests still need destination owner dispatch.</Text>
                  {agentHostIds.map(id => <Text key={id} style={styles.hint}>{measurementLabel(id)}: {policy.hostAllowlist.includes(id) ? "allowed" : "not allowed"}</Text>)}
                  {!agentSourceId || (managedPlacement && missingAgentDestinations)
                    ? <Text style={styles.notice}>Paired agent requests are unavailable on this connection.</Text> : null}
                  <SwarmButton title="Allow paired agent hosts" disabled={!canEditPolicy || !agentSourceId ||
                    (managedPlacement && missingAgentDestinations) || agentHostIds.every(id => policy.hostAllowlist.includes(id))}
                    onPress={() => editPolicy({ hostAllowlist: [...new Set([...policy.hostAllowlist, ...agentHostIds])] })} />
                </View> : null}
                {missingProviders.length && !paired ? <Text style={styles.notice}>Allow these providers and save before starting: {missingProviders.join(", ")}.</Text> : null}
                {providerChoices.length ? <>
                  <Text style={styles.nodeTitle}>Allowed providers</Text>
                  <View style={styles.controlRow}>{providerChoices.map((provider) => {
                    const enabled = policy.providerAllowlist.includes(provider);
                    return <SwarmButton key={provider} title={provider} label={`${enabled ? "Remove" : "Allow"} provider ${provider}`} pressed={enabled} disabled={!canEditPolicy} onPress={() => editPolicy({
                      providerAllowlist: enabled ? policy.providerAllowlist.filter((item) => item !== provider) : [...policy.providerAllowlist, provider],
                    })} />;
                  })}</View>
                </> : null}
                {policyDraft?.scope === policyScope && policyDraft.revision !== undefined ? <Text style={styles.hint}>
                  {policyDraft.revision !== detail?.policyRevision ? "Guardrails changed. Discard these edits and review the current revision." :
                    `Revision ${policyDraft.revision + 1} will apply to future runs of ${selected.title}. ${selected.nodes.filter((node) => node.provider && policy.providerAllowlist.includes(node.provider)).length} agent nodes allowed.`}
                </Text> : null}
                <Text style={styles.hint}>Network access {policy.networkAllowed ? "allowed" : "blocked"} · two-person R3 {policy.requireTwoPersonR3 ? "required" : "off"}</Text>
                {canSavePolicy && policyApprovalRequired ? <View style={styles.parentReview}>
                  <Text accessibilityRole="header" style={styles.nodeTitle}>Review policy change</Text>
                  <Text style={styles.hint}>These edits are a preview. Save policy submits the change with the one-use approval.</Text>
                  <SwarmManagedApprovalField label="One-use policy approval" approval={policyApproval}
                    review={client && policyDraft.revision !== undefined ? () => client.reviewSwarmChange(selected.id, {
                      action: "policy", expectedPolicyRevision: policyDraft.revision!, policy: policyDraft.value,
                    }) : undefined}
                    target={`Approve these guardrails for ${selected.title} (${selected.id}) in workspace ${workspaceId}, from revision ${detail?.policyRevision} on ${info?.hostname || info?.serverId || "this host"}.`} />
                </View> : null}
                <View style={styles.controlRow}>
                  <SwarmButton title={policy.networkAllowed ? "Block network" : "Allow network"} disabled={!canEditPolicy} onPress={() => editPolicy({ networkAllowed: !policy.networkAllowed, ...(!policy.networkAllowed && policy.allowParentReview ? { allowParentReview: false } : {}) })} />
                  <SwarmButton title={policy.requireTwoPersonR3 ? "One-person R3" : "Two-person R3"} disabled={!canEditPolicy} onPress={() => editPolicy({ requireTwoPersonR3: !policy.requireTwoPersonR3 })} />
                  <SwarmButton title="Save policy" disabled={!canSavePolicy || (policyApprovalRequired && !policyApproval.ready)} onPress={() => void savePolicy()} />
                  {hasPolicyEdits ? <SwarmButton title="Discard policy edits" onPress={() => {
                    policyApproval.clear();
                    setPolicyDraft(null);
                  }} /> : null}
                </View>
              </View> : null}
              {selectedRun && detail ? <View style={styles.subpanel}>
                <Text style={styles.sectionTitle}>Execution and evidence</Text>
                {visible && !paired ? detailState?.reviewEvidenceUnavailable
                  ? <Text style={styles.hint} accessibilityLiveRegion="polite">Reviewer evidence is unavailable until the run can be inspected again.</Text>
                  : <SwarmReviewComparison key={JSON.stringify([info?.serverId, snapshotScope, selectedRun.id])}
                    detail={detail} workspaceId={workspaceId} runId={selectedRun.id} /> : null}
                {detail.policyRevision === undefined ? <Text style={styles.hint}>This host does not report revisioned Swarm controls.</Text> : null}
                {detail.swarm.nodes.map((node) => {
                  const host = managedHub && node.hubMeasurement && node.pairedMeasurement?.managed && node.hostId
                    ? { serverId: node.hostId, registrationId: node.pairedMeasurement.registrationId, label: "Paired Research host" }
                    : allPlacementHosts.find(entry => entry.serverId === node.hostId && entry.registrationId === node.pairedMeasurement?.registrationId);
                  const sourceId = node.hubMeasurement ? pairedHubSourceId : measurementSourceId;
                  const measurementDestination = sourceId && host && (!node.hubMeasurement || !hasPolicyEdits) ? { ...host, sourceId } : undefined;
                  const agentHost = measurementHosts.find(entry => entry.serverId === node.hostId && entry.registrationId === node.pairedAgent?.registrationId);
                  const agentDestination = agentSourceId && agentHost ? { ...agentHost, sourceId: agentSourceId } : undefined;
                  return <SwarmNodeControls key={`${snapshotScope}:${selectedRun.id}:${node.id}:${node.agentId ?? ""}`} node={node} run={selectedRun} detail={detail} writable={writable && !paired && !reviewBlocked} agents={changeReview ? agents.filter(agent => agent.id === node.agentId) : agents}
                    overrideSelection={overrideSelection} onSelectOverride={setOverrideSelection}
                    onReviewOverride={client && !paired ? (review) => client.reviewSwarmChange(selected.id, review) : undefined}
                    pairedRetry={writable && pairedRetry}
                    pairedDestination={writable ? pairedDestination : undefined}
                    measurementDestination={measurementDestination}
                    agentDestination={agentDestination}
                    hubMeasurementHost={!hasPolicyEdits ? hubMeasurementHost : undefined}
                    onRetry={() => void control("retry", node.id)}
                    onCommand={(attempt, action) => {
                      if (!client || !visible || !writable || detail.policyRevision === undefined || detail.runId !== undefined && detail.runId !== selectedRun.id) return Promise.resolve(false);
                      if (paired && (action.action !== "dispatch" ||
                          pairedDispatchAttempt(detail, selectedRun, node, pairedDestination?.serverId)?.id !== attempt.id)) return Promise.resolve(false);
                      if (node.pairedMeasurement && (action.action === "handoff" || action.action === "reassign" ||
                        (action.action === "dispatch" && (!measurementDestination ||
                          ownerMeasurementDispatchAttempt(detail, selectedRun, node, measurementDestination.sourceId, measurementDestination.serverId)?.id !== attempt.id)))) return Promise.resolve(false);
                      if (node.hubMeasurement && !node.pairedMeasurement && (action.action === "handoff" || action.action === "reassign" ||
                        (action.action === "dispatch" && (hasPolicyEdits ||
                          hubDispatchAttempt(detail, selectedRun, node, hubMeasurementHost)?.id !== attempt.id)))) return Promise.resolve(false);
                      if (node.pairedAgent && (action.action === "handoff" || action.action === "reassign" ||
                          (action.action === "dispatch" && (!agentDestination ||
                          ownerAgentRequestAttempt(detail, selectedRun, node, agentDestination.sourceId, agentDestination.serverId)?.id !== attempt.id)))) return Promise.resolve(false);
                      if (detail.incomingPairedAgent && (action.action === "handoff" || action.action === "reassign" ||
                          (action.action === "dispatch" && incomingAgentDispatchAttempt(detail, selectedRun, node)?.id !== attempt.id))) return Promise.resolve(false);
                      const managedOverride = action.action === "override" && action.approval !== undefined;
                      if (changeReview && action.action === "reassign") return Promise.resolve(false);
                      const command: SwarmNodeCommand = { ...action, swarmId: selected.id, runId: selectedRun.id, nodeId: node.id, attemptId: attempt.id, idempotencyKey: randomUUID(), expectedRunRevision: selectedRun.revision, expectedPolicyRevision: detail.policyRevision };
                      return write(async () => {
                        if (changeReview && action.action === "dispatch") {
                          const epoch = reviewEpoch.current;
                          await checkReviewers(client, detail.swarm, checkoutDirectory);
                          if (reviewBlocked || epoch !== reviewEpoch.current || (attempt.agentId && attempt.agentId !== node.agentId)) {
                            throw new Error("Review assignment changed. Check the current run.");
                          }
                        }
                        const result = await client.commandSwarmNode(command);
                        if (!result.accepted) throw new Error("This node action was not accepted.");
                        if ((changeReview || managedOverride || paired || node.hubMeasurement || node.pairedMeasurement || node.pairedAgent || detail.incomingPairedAgent) && (result.swarmId !== command.swarmId || result.runId !== command.runId ||
                            result.nodeId !== command.nodeId || result.attemptId !== command.attemptId ||
                            result.policyRevision !== command.expectedPolicyRevision ||
                            result.revision <= command.expectedRunRevision)) {
                          throw new Error("The host did not confirm this attempt. Review its status before trying again.");
                        }
                      }, managedOverride ? "Could not confirm the evaluation override. Review the current result before using another approval." : undefined);
                    }}
                  />
                })}
              </View> : null}
              {detail?.approvals.some((item) => item.runId === runId) ? <View style={styles.subpanel}>
                <Text style={styles.sectionTitle}>Approval inbox</Text>
                {detail.approvals.filter((item) => item.runId === runId).map((approval) => (
                  <SwarmApprovalCard key={approval.id} approval={approval} node={detail.swarm.nodes.find((node) => node.id === approval.nodeId)}
                    artifacts={detail.artifacts} evaluations={detail.evaluations} writable={writable && !paired} policyRevision={detail.policyRevision}
                    onDecide={(decision, reason) => decideApproval(approval, decision, reason)} />
                ))}
              </View> : null}
              {!paired ? <View style={styles.subpanel}><Text style={styles.sectionTitle}>Agent handoffs</Text><Text style={styles.hint}>Messages are scoped to this workspace and run, with explicit sender and recipient identities.</Text>{graphMessages.map((message) => <View key={message.id} style={styles.approval}><View style={styles.approvalCopy}><Text style={styles.nodeTitle}>{message.senderId} → {message.recipientId}</Text><Text style={styles.nodeDeps}>{message.body}</Text></View></View>)}<Text style={styles.hint} accessibilityLiveRegion="polite">{graphState?.status === "live" ? "Live handoffs" : graphState?.status === "snapshot" ? "Handoff snapshot" : graphState?.status === "unavailable" ? "Handoffs unavailable" : connected ? "Loading handoffs" : "Handoffs disconnected"}</Text><View style={styles.controlRow}>{handoffTargets.map((target) => <SwarmButton key={target.id} title={target.label} label={`Send handoff to ${target.label}`} pressed={recipientId === target.id} onPress={() => setRecipientId(target.id)} />)}</View><View style={styles.controlRow}><TextInput value={messageBody} onChangeText={setMessageBody} style={styles.messageInput} placeholder="Send a bounded handoff" placeholderTextColor="#748091" accessibilityLabel="Agent handoff message"/><SwarmButton title="Send" disabled={!connected || !recipientId || !messageBody.trim()} onPress={() => void sendGraphMessage()} /></View></View> : null}
            </View> : !reviewSetup && canView ? <Text style={styles.empty}>{paired ? "No swarms on this host yet." : "Create a swarm to start drawing its execution graph."}</Text> : null}
            </>}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const styles = StyleSheet.create({
  parentReview: { borderLeftWidth: 3, borderLeftColor: "#f1b24a", paddingLeft: 12, gap: 8, alignItems: "flex-start" },
  backdrop: { flex: 1, alignItems: "center", justifyContent: "center", padding: 24, backgroundColor: "rgba(8, 12, 18, 0.68)" },
  panel: { width: "100%", maxWidth: 760, maxHeight: "94%", borderRadius: 18, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", overflow: "hidden" },
  header: { flexDirection: "row", justifyContent: "space-between", alignItems: "flex-start", padding: 24, borderBottomWidth: 1, borderBottomColor: "#2a323e" },
  headerCopy: { flex: 1, minWidth: 0, marginRight: 12 },
  eyebrow: { color: "#f1b24a", fontSize: 11, fontWeight: "800", letterSpacing: 1.6 }, title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700", marginTop: 5 }, subtitle: { color: "#8f9baa", fontSize: 13, marginTop: 5 },
  close: { width: 34, height: 34, alignItems: "center", justifyContent: "center", borderRadius: 17, backgroundColor: "#222a35" }, closeText: { color: "#dce3eb", fontSize: 24, lineHeight: 25 }, content: { padding: 24, gap: 12 }, notice: { color: "#f1b24a", backgroundColor: "#332814", borderRadius: 10, padding: 12, fontSize: 13 }, error: { color: "#ff9f9f", backgroundColor: "#3a1e24", borderRadius: 10, padding: 12, fontSize: 13 },
  sectionTitle: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" }, hint: { color: "#8f9baa", fontSize: 12, lineHeight: 17, marginTop: 6 }, disabled: { opacity: 0.55 },
  swarmTabs: { gap: 8 }, swarmTab: { paddingHorizontal: 13, paddingVertical: 9, borderRadius: 999, backgroundColor: "#222a35" }, swarmTabSelected: { backgroundColor: "#43321a", borderWidth: 1, borderColor: "#f1b24a" }, swarmTabText: { color: "#d7dee8", fontSize: 12, fontWeight: "600" }, graphCard: { padding: 16, borderRadius: 14, backgroundColor: "#1b222c" }, graphHeader: { flexDirection: "row", flexWrap: "wrap", justifyContent: "space-between", gap: 12 }, controlRow: { flexDirection: "row", gap: 6, flexWrap: "wrap" }, smallButton: { paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#2a3544" }, messageInput: { flex: 1, minWidth: 180, paddingHorizontal: 9, paddingVertical: 8, borderRadius: 8, borderWidth: 1, borderColor: "#465365", color: "#f7f8fa", fontSize: 12 }, smallButtonDanger: { paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#4a2429" }, approveButton: { paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#21644b" }, smallText: { color: "#dce3eb", fontSize: 12, fontWeight: "700" }, nodeTitle: { color: "#f7f8fa", fontSize: 13, fontWeight: "700" }, nodeDeps: { color: "#748091", fontSize: 10, marginTop: 4 }, metrics: { flexDirection: "row", flexWrap: "wrap", gap: 8, marginTop: 12 }, metric: { color: "#ffd27e", fontSize: 12, backgroundColor: "#332814", borderRadius: 7, paddingHorizontal: 9, paddingVertical: 6 }, subpanel: { marginTop: 14, padding: 12, borderRadius: 10, gap: 8, backgroundColor: "#202936" }, approval: { flexDirection: "row", justifyContent: "space-between", alignItems: "center", gap: 8, paddingVertical: 9, borderTopWidth: 1, borderTopColor: "#303946" }, approvalCopy: { flex: 1 }, empty: { color: "#9ba7b5", fontSize: 14, paddingVertical: 16 },
});
