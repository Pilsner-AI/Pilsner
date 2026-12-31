import {
  WorkspaceSwarmControlResponseSchema,
  WorkspaceSwarmDraftResponseSchema,
  WorkspaceSwarmInspectResponseSchema,
  WorkspaceSwarmListResponseSchema,
  WorkspaceSwarmNodeResponseSchema,
  type SwarmDefinition,
  type SwarmInspect,
  type SwarmNode,
  type SwarmRun,
} from "@getpaseo/protocol/swarm";
import { CryptoDigestAlgorithm, digestStringAsync, randomUUID } from "expo-crypto";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { SheetAwareTextInput } from "@/components/ui/text-input/sheet-aware";
import { handoffsUnavailable, PairedSwarmHandoffs } from "@/components/paired-swarm-handoffs";
import { pairedDestinationLabel, pairedDispatchAttempt, pairedRunOffer } from "@/components/paired-swarm-dispatch";
import type {
  RelayLink,
  RelayOperations,
  RelayRegistration,
  RelayWorkspace,
} from "./native-relay-link-contract";

type Action = "pause" | "resume" | "cancel" | "emergencyStop";
type Props = {
  host: RelayRegistration; workspace: RelayWorkspace; link: RelayLink;
  invalidate?: number; onAccessLost?: () => void;
};
type Request = RelayOperations["swarm"]["input"]["request"];
type Detail = SwarmInspect;
type Selection = { swarmId: string; runId?: string };
type Control = { action: Action } | { action: "run" } | { action: "retry"; nodeId: string }
  | { action: "dispatch"; nodeId: string; attemptId: string };
type Intent = { detail: Detail; control: Control };
type Current = () => boolean;
const accessNotice =
  "Swarms are unavailable on this connection. Ask the workspace owner to grant access.";
const uncertainNotice = "The host did not confirm the action. Refresh before trying again.";

function latestAttempt(detail: Detail, runId: string, nodeId: string) {
  return detail.attempts.reduce<(typeof detail.attempts)[number] | undefined>(
    (latest, attempt) =>
      attempt.runId === runId &&
      attempt.nodeId === nodeId &&
      (!latest || attempt.attempt > latest.attempt)
        ? attempt
        : latest,
    undefined,
  );
}

function canRetry(detail: Detail, run: SwarmRun, nodeId: string) {
  const latest = latestAttempt(detail, run.id, nodeId);
  const node = detail.swarm.nodes.find((item) => item.id === nodeId);
  return (
    !!detail.policyRevision &&
    run.status === "running" &&
    run.id === detail.runId &&
    detail.retryableNodeIds?.includes(nodeId) === true &&
    latest?.status === "failed" &&
    !!node &&
    latest.attempt < node.maxAttempts
  );
}

export function PairedSwarms(props: Props) {
  if (!props.host.enabled) return <Text style={styles.note}>{accessNotice}</Text>;
  return (
    <ScopedSwarms
      key={JSON.stringify([props.host.registrationId, props.host.serverId, props.workspace.id])}
      {...props}
    />
  );
}

function ScopedSwarms({ host, workspace, link, invalidate, onAccessLost }: Props) {
  const { t } = useTranslation();
  const [swarms, setSwarms] = useState<SwarmDefinition[] | null>(null);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [opened, setOpened] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<Intent | null>(null);
  const [draftReview, setDraftReview] = useState<Detail | null>(null);
  const [draftTitle, setDraftTitle] = useState("");
  const [savedDraft, setSavedDraft] = useState("");
  const scope = useRef<symbol | null>(null);
  const pending = useRef<symbol | null>(null);
  const selected = useRef<Selection | null>(null);
  const liveDetail = useRef<Detail | null>(null);
  const keys = useRef(new Map<string, string>());
  const registrationId = host.registrationId;
  const workspaceId = workspace.id;

  useLayoutEffect(() => {
    scope.current = Symbol();
    selected.current = null;
    liveDetail.current = null;
    setDetail(null);
    setSwarms(null);
    setConfirm(null);
    setDraftReview(null);
    setSavedDraft("");
    setError("");
    setBusy(false);
    return () => {
      scope.current = null;
      pending.current = null;
    };
  }, [link, invalidate]);

  useLayoutEffect(() => {
    keys.current.clear();
    setOpened(false);
  }, [link]);

  function show(next: Detail | null) {
    liveDetail.current = next;
    setDetail(next);
    setConfirm(null);
    setDraftReview(null);
  }

  async function call(request: Request) {
    const reply = await link({ op: "swarm", registrationId, request });
    if (!reply.ok) throw new Error(reply.error === "uncertain" ? uncertainNotice : accessNotice);
    return reply.result;
  }

  async function act(task: (current: Current) => Promise<void>, action = false) {
    const lifetime = scope.current;
    if (!lifetime || pending.current) return;
    pending.current = lifetime;
    const current = () => scope.current === lifetime;
    setBusy(true);
    setError("");
    setConfirm(null);
    setDraftReview(null);
    setSavedDraft("");
    try {
      await task(current);
    } catch (failure) {
      if (current()) {
        show(null);
        const uncertain = action && failure instanceof Error && failure.message === uncertainNotice;
        if (!uncertain) {
          setSwarms(null);
          onAccessLost?.();
        }
        setError(uncertain ? uncertainNotice : accessNotice);
      }
    } finally {
      if (current()) {
        pending.current = null;
        setBusy(false);
      }
    }
  }

  async function list(current: Current) {
    const requestId = randomUUID();
    const payload = WorkspaceSwarmListResponseSchema.parse(
      await call({
        type: "workspace.swarm.list.request",
        requestId,
        workspaceId,
      }),
    ).payload;
    if (!current()) return;
    if (
      payload.requestId !== requestId ||
      payload.workspaceId !== workspaceId ||
      payload.swarms.some((item) => item.workspaceId !== workspaceId)
    ) {
      throw new Error(accessNotice);
    }
    setSwarms(payload.swarms);
    const target = selected.current;
    if (target && payload.swarms.some((item) => item.id === target.swarmId)) {
      await inspect(target, current);
    } else {
      selected.current = null;
      show(null);
    }
  }

  async function inspect(target: Selection, current: Current, minimumRevision?: number) {
    show(null);
    selected.current = target;
    const requestId = randomUUID();
    const payload = WorkspaceSwarmInspectResponseSchema.parse(
      await call({
        type: "workspace.swarm.inspect.request",
        requestId,
        ...target,
      }),
    ).payload;
    if (!current() || selected.current !== target) return;
    if (
      payload.requestId !== requestId ||
      payload.swarm.id !== target.swarmId ||
      payload.swarm.workspaceId !== workspaceId ||
      (target.runId && payload.runId !== target.runId) ||
      payload.runs.some((run) => run.swarmId !== target.swarmId) ||
      (payload.runId && !payload.runs.some((run) => run.id === payload.runId))
    ) {
      throw new Error(accessNotice);
    }
    if (
      minimumRevision !== undefined &&
      !payload.runs.some((run) => run.id === payload.runId && run.revision >= minimumRevision)
    ) {
      throw new Error(uncertainNotice);
    }
    selected.current = { swarmId: payload.swarm.id, runId: payload.runId ?? undefined };
    show(payload);
  }

  const run = detail?.runs.find((item) => item.id === detail.runId);
  const offer = pairedRunOffer(detail, host.serverId);
  const draft = detail?.pairedDraft;
  const canDraft = !!detail && !!draft && draft.workspaceId === workspaceId && draft.targetHostId === host.serverId
    && draft.sourceSwarmId === detail.swarm.id && draft.policyRevision === detail.policyRevision
    && detail.policy.allowPairedDraftCreation === true && detail.policy.hostAllowlist.includes(host.serverId);
  const reviewedTitle = draftTitle.trim();
  const validTitle = !!reviewedTitle && new TextEncoder().encode(reviewedTitle).length <= 120
    && !/[\x00-\x1f\x7f-\x9f]/.test(reviewedTitle);

  function receiptKey(key: string) {
    const existing = keys.current.get(key);
    if (existing) return existing;
    if (keys.current.size >= 32) {
      const oldest = keys.current.keys().next();
      if (!oldest.done) keys.current.delete(oldest.value);
    }
    const value = randomUUID();
    keys.current.set(key, value);
    return value;
  }

  function saveDraft() {
    if (!canDraft || !validTitle || draftReview !== detail || !draft) return;
    const snapshot = detail;
    void act(async (current) => {
      if (!current() || liveDetail.current !== snapshot) return;
      const { version, sourceSwarmId, targetHostId, policyRevision, definitionDigest } = draft;
      // Backgrounding unmounts the paired workspace. Reconstruct the same key
      // after reconnect without persisting the proposed title on the device.
      const idempotencyKey = await digestStringAsync(CryptoDigestAlgorithm.SHA256, JSON.stringify([
        "paired-swarm-draft", version, registrationId, targetHostId, workspaceId,
        sourceSwarmId, policyRevision, definitionDigest, reviewedTitle,
      ]));
      if (!current() || liveDetail.current !== snapshot) return;
      const requestId = randomUUID();
      const result = WorkspaceSwarmDraftResponseSchema.safeParse(await call({
        type: "workspace.swarm.draft.request", requestId, version, workspaceId, sourceSwarmId,
        targetHostId, expectedPolicyRevision: policyRevision, expectedDefinitionDigest: definitionDigest,
        title: reviewedTitle, idempotencyKey,
      }));
      if (!current() || liveDetail.current !== snapshot) return;
      if (!result.success) throw new Error(uncertainNotice);
      const { requestId: confirmed, receipt, swarm } = result.data.payload;
      const [node] = swarm.nodes;
      if (confirmed !== requestId || receipt.version !== version || receipt.workspaceId !== workspaceId ||
          receipt.sourceSwarmId !== sourceSwarmId || receipt.targetHostId !== targetHostId ||
          receipt.policyRevision !== policyRevision || receipt.definitionDigest !== definitionDigest ||
          receipt.title !== reviewedTitle || receipt.idempotencyKey !== idempotencyKey ||
          swarm.workspaceId !== workspaceId || swarm.id === sourceSwarmId || swarm.ownerId === "local-owner" ||
          swarm.title !== reviewedTitle || swarm.nodes.length !== 1 || swarm.evaluatorRequired ||
          swarm.autoApproveThrough !== draft.autoApproveThrough ||
          swarm.budget.wallClockSeconds !== draft.wallClockSeconds || swarm.budget.providerBudgetCents !== 0 ||
          swarm.budget.maxParallel !== 1 || swarm.budget.maxChildren !== 1 || swarm.budget.maxDepth !== 1 ||
          !node || node.id !== draft.nodeId || node.title !== draft.nodeTitle || node.riskClass !== draft.riskClass ||
          node.kind !== "experiment" || node.experimentId !== draft.experimentId || node.topology !== "local" ||
          node.hostId !== targetHostId || node.maxAttempts !== 1 || node.dependsOn.length || node.requiredArtifacts.length ||
          node.provider !== undefined || node.agentId !== undefined || node.prompt !== undefined ||
          node.pairedMeasurement !== undefined || node.pairedAgent !== undefined || (node.reservedCents ?? 0) !== 0) {
        throw new Error(uncertainNotice);
      }
      setSwarms((items) => [swarm, ...(items ?? []).filter((item) => item.id !== swarm.id)]);
      setSavedDraft(swarm.title);
    }, true);
  }

  async function control(intent: Intent, current: Current) {
    const snapshot = intent.detail;
    const action = intent.control;
    const selectedRun = snapshot.runs.find((item) => item.id === snapshot.runId);
    if (!current() || liveDetail.current !== snapshot || !snapshot.policyRevision) return;
    if (action.action === "run") {
      const queue = pairedRunOffer(snapshot, host.serverId);
      if (!queue) return;
      const requestId = randomUUID();
      const result = WorkspaceSwarmControlResponseSchema.safeParse(await call({
        type: "workspace.swarm.control.request", ...queue.fields, requestId, idempotencyKey: receiptKey(queue.key),
      }));
      if (!current() || liveDetail.current !== snapshot) return;
      const receipt = result.data?.payload;
      if (!receipt?.runId || !queue.accepts(receipt, requestId)) throw new Error(uncertainNotice);
      await inspect({ swarmId: queue.graph.id, runId: receipt.runId }, current, receipt.revision);
      if (current()) keys.current.delete(queue.key);
      return;
    }
    if (!selectedRun) return;
    if (action.action === "retry" && !canRetry(snapshot, selectedRun, action.nodeId)) return;
    if (action.action === "dispatch") {
      const node = snapshot.swarm.nodes.find(item => item.id === action.nodeId);
      if (!node || pairedDispatchAttempt(snapshot, selectedRun, node, host.serverId)?.id !== action.attemptId) return;
    }

    const key = JSON.stringify([
      snapshot.swarm.id,
      selectedRun.id,
      selectedRun.revision,
      snapshot.policyRevision,
      action.action,
      "nodeId" in action ? action.nodeId : null,
      "attemptId" in action ? action.attemptId : null,
    ]);
    const idempotencyKey = receiptKey(key);
    const requestId = randomUUID();
    const target = { swarmId: snapshot.swarm.id, runId: selectedRun.id };
    const fields = {
      requestId, ...target, expectedRunRevision: selectedRun.revision,
      expectedPolicyRevision: snapshot.policyRevision, idempotencyKey,
    };
    if (action.action === "dispatch") {
      const result = WorkspaceSwarmNodeResponseSchema.safeParse(await call({
        type: "workspace.swarm.node.request", ...fields, nodeId: action.nodeId,
        attemptId: action.attemptId, operation: { action: "dispatch" },
      }));
      if (!current() || liveDetail.current !== snapshot) return;
      const receipt = result.data?.payload;
      if (!receipt?.accepted || receipt.requestId !== requestId ||
          receipt.swarmId !== target.swarmId || receipt.runId !== target.runId ||
          receipt.nodeId !== action.nodeId || receipt.attemptId !== action.attemptId ||
          receipt.policyRevision !== snapshot.policyRevision || receipt.revision <= selectedRun.revision) {
        throw new Error(uncertainNotice);
      }
      await inspect(target, current, receipt.revision);
      if (current()) keys.current.delete(key);
      return;
    }
    const result = WorkspaceSwarmControlResponseSchema.safeParse(
      await call({
        type: "workspace.swarm.control.request",
        ...fields,
        ...action,
      }),
    );
    if (!current() || liveDetail.current !== snapshot) return;
    if (!result.success) throw new Error(uncertainNotice);
    const { payload } = result.data;
    if (
      payload.requestId !== requestId ||
      !payload.accepted ||
      payload.swarmId !== snapshot.swarm.id ||
      payload.runId !== selectedRun.id ||
      (payload.revision !== undefined && payload.revision < selectedRun.revision) ||
      (action.action === "retry" &&
        (!payload.revision || payload.revision <= selectedRun.revision ||
          payload.policyRevision !== snapshot.policyRevision)) ||
      (payload.policyRevision !== undefined && payload.policyRevision !== snapshot.policyRevision)
    ) {
      throw new Error(uncertainNotice);
    }
    await inspect(target, current, payload.revision);
    if (current()) keys.current.delete(key);
  }

  const choose = (next: Control) => {
    setDraftReview(null);
    if (detail) setConfirm({ detail, control: next });
  };
  const confirmed = () => confirm && void act((current) => control(confirm, current), true);
  const immediate = (next: Control) =>
    detail && void act((current) => control({ detail, control: next }, current), true);

  return (
    <View style={styles.section}>
      {!opened ? (
        <Button
          variant="secondary"
          onPress={() => {
            setOpened(true);
            void act(list);
          }}
        >
          Open Swarms
        </Button>
      ) : (
        <>
          <Text accessibilityRole="header" style={styles.heading}>
            Swarms
          </Text>
          <Button variant="secondary" disabled={busy} loading={busy} onPress={() => void act(list)}>
            Refresh Swarms
          </Button>
          {error ? (
            <Text accessibilityRole="alert" style={styles.note}>
              {error}
            </Text>
          ) : null}
          {savedDraft ? <Text accessibilityLiveRegion="polite" style={styles.note}>
            Saved {savedDraft} as a draft. No run was started. The host owner can open it in Swarms.
          </Text> : null}
          {swarms?.length === 0 ? (
            <Text style={styles.note}>No swarms in this workspace.</Text>
          ) : null}
          {swarms?.map((swarm) => (
            <Button
              key={swarm.id}
              variant="secondary"
              disabled={busy}
              onPress={() => void act((current) => inspect({ swarmId: swarm.id }, current))}
            >
              {swarm.title}
            </Button>
          ))}
          {detail ? (
            <View style={styles.section}>
              <Text accessibilityRole="header" style={styles.heading}>
                {detail.swarm.title}
              </Text>
              <Text style={styles.note}>
                {t("devices.pairedSwarm.nodeCount", { count: detail.swarm.nodes.length })}
              </Text>
              {canDraft && draft ? draftReview === detail ? (
                <View style={styles.card}>
                  <Text accessibilityRole="header" style={styles.heading}>Review Swarm draft</Text>
                  <Text style={styles.note}>Workspace: {workspace.name}</Text>
                  <Text selectable style={styles.note}>Host: {host.label ? `${host.label} (${host.serverId})` : host.serverId}</Text>
                  <Text style={styles.note}>Measurement: {draft.experimentTitle} ({draft.nodeTitle})</Text>
                  <Text selectable style={styles.note}>Commit: {draft.baselineCommit}</Text>
                  <Text style={styles.note}>Source bytes · {draft.wallClockSeconds} seconds · one attempt · no provider spend</Text>
                  <Text style={styles.note}>Source policy revision {draft.policyRevision}. Saving only creates a draft.</Text>
                  <Text style={styles.note}>Reuse the same name to recover a save. Choose a different name for another draft.</Text>
                  <Text style={styles.copy}>Draft name</Text>
                  <SheetAwareTextInput accessibilityLabel="Draft name" style={styles.input} value={draftTitle} maxLength={120}
                    onChangeText={setDraftTitle} editable={!busy} />
                  <Button disabled={busy || !validTitle} onPress={saveDraft}>Confirm save draft</Button>
                  <Button variant="secondary" disabled={busy} onPress={() => setDraftReview(null)}>Dismiss draft review</Button>
                </View>
              ) : <Button disabled={busy} onPress={() => {
                setConfirm(null);
                setDraftTitle("");
                setSavedDraft("");
                setDraftReview(detail);
              }}>Create measurement draft</Button> : null}
              {offer ? confirm?.control.action === "run" ? <>
                <Text style={styles.note}>{t("devices.pairedSwarm.queuePrompt", {
                  title: offer.graph.title, revision: offer.fields.expectedPolicyRevision,
                  host: pairedDestinationLabel(host.label?.trim() || t("devices.pairedSwarm.host"), host.serverId),
                })}</Text>
                {offer.graph.nodes.map(node => <Text key={node.id} style={styles.note}>{node.title}</Text>)}
                <Button disabled={busy} onPress={confirmed}>{t("devices.pairedSwarm.confirmQueue")}</Button>
                <Button disabled={busy} variant="secondary" onPress={() => setConfirm(null)}>{t("devices.pairedSwarm.dismissQueue")}</Button>
              </> : <Button disabled={busy} onPress={() => choose({ action: "run" })}>{t("devices.pairedSwarm.queueRun")}</Button> : null}
              {detail.runs.map((item, index) => (
                <Button
                  key={item.id}
                  variant="secondary"
                  disabled={busy}
                  accessibilityLabel={item.status + " run " + (index + 1)}
                  accessibilityState={{ selected: item.id === run?.id }}
                  onPress={() =>
                    void act((current) =>
                      inspect({ swarmId: detail.swarm.id, runId: item.id }, current),
                    )
                  }
                >
                  Inspect {item.status} run
                </Button>
              ))}
              {run ? (
                <>
                  <Text style={styles.note}>Swarm run status: {run.status}</Text>
                  <PairedSwarmHandoffs link={link} registrationId={registrationId} detail={detail} run={run}
                    disabled={busy} onUnavailable={() => {
                      scope.current = Symbol();
                      selected.current = null;
                      pending.current = null;
                      setBusy(false);
                      show(null);
                      setSwarms(null);
                      setError(handoffsUnavailable);
                      onAccessLost?.();
                    }} />
                  {detail.swarm.nodes.map((node) => (
                    <NodeReview
                      key={JSON.stringify([run.id, node.id])}
                      detail={detail}
                      run={run}
                      node={node}
                      busy={busy}
                      host={host}
                      dispatching={confirm?.control.action === "dispatch" && confirm.control.nodeId === node.id}
                      onDispatch={attemptId => choose({ action: "dispatch", nodeId: node.id, attemptId })}
                      retrying={
                        confirm?.control.action === "retry" && confirm.control.nodeId === node.id
                      }
                      onRetry={() => choose({ action: "retry", nodeId: node.id })}
                      onConfirm={confirmed}
                      onDismiss={() => setConfirm(null)}
                    />
                  ))}
                </>
              ) : null}
              {run && ["queued", "running", "paused"].includes(run.status) ? (
                <>
                  {run.status === "paused" ? (
                    <Button disabled={busy} onPress={() => immediate({ action: "resume" })}>
                      Resume Swarm
                    </Button>
                  ) : (
                    <Button disabled={busy} onPress={() => immediate({ action: "pause" })}>
                      Pause Swarm
                    </Button>
                  )}
                  <Button
                    variant="secondary"
                    disabled={busy}
                    onPress={() => choose({ action: "cancel" })}
                  >
                    Cancel Swarm
                  </Button>
                  <Button
                    variant="secondary"
                    disabled={busy}
                    onPress={() => choose({ action: "emergencyStop" })}
                  >
                    Emergency stop
                  </Button>
                  {confirm && (confirm.control.action === "cancel" || confirm.control.action === "emergencyStop") ? (
                    <>
                      <Text style={styles.note}>
                        {confirm.control.action === "cancel"
                          ? "Cancel this run?"
                          : "Stop this run immediately?"}
                      </Text>
                      <Button disabled={busy} onPress={confirmed}>
                        {confirm.control.action === "cancel"
                          ? "Confirm cancellation"
                          : "Confirm emergency stop"}
                      </Button>
                      <Button variant="secondary" disabled={busy} onPress={() => setConfirm(null)}>
                        Keep running
                      </Button>
                    </>
                  ) : null}
                </>
              ) : null}
            </View>
          ) : null}
        </>
      )}
    </View>
  );
}

const statusLabel = (status: string) => status.replaceAll("_", " ");

function NodeReview({
  detail,
  run,
  node,
  busy,
  host,
  dispatching,
  onDispatch,
  retrying,
  onRetry,
  onConfirm,
  onDismiss,
}: {
  detail: Detail;
  run: SwarmRun;
  node: SwarmNode;
  busy: boolean;
  host: RelayRegistration;
  dispatching: boolean;
  onDispatch: (attemptId: string) => void;
  retrying: boolean;
  onRetry: () => void;
  onConfirm: () => void;
  onDismiss: () => void;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [artifactId, setArtifactId] = useState<string | null>(null);
  const attempts = detail.attempts
    .filter((item) => item.runId === run.id && item.nodeId === node.id)
    .sort((a, b) => b.attempt - a.attempt);
  const latest = attempts[0];
  const failureReason = latest?.failureReason;
  const discarded =
    node.kind === "experiment" &&
    latest &&
    failureReason === `Experiment exprun_swarm_${latest.id}: ended with Discarded`;
  const scoped = (item: { runId: string; nodeId: string; attemptId?: string | null }) =>
    item.runId === run.id &&
    item.nodeId === node.id &&
    (!item.attemptId || attempts.some((attempt) => attempt.id === item.attemptId));
  const artifacts = detail.artifacts.filter(scoped);
  const evaluations = detail.evaluations.filter(scoped);
  const retry = canRetry(detail, run, node.id);
  const launch = pairedDispatchAttempt(detail, run, node, host.serverId);
  const attemptLabel = (id?: string | null) => {
    const match = id ? attempts.find((item) => item.id === id) : null;
    return match ? "Attempt " + match.attempt : null;
  };

  return (
    <View style={styles.card}>
      <Text accessibilityRole="header" style={styles.heading}>
        {node.title}
      </Text>
      <Text style={styles.note}>
        Node status: {latest ? statusLabel(latest.status) : "No attempt yet"}
      </Text>
      {failureReason ? (
        <Text selectable style={styles.note}>
          {t("devices.pairedSwarm.failure", {
            reason: discarded ? t("devices.pairedSwarm.discarded") : failureReason,
          })}
        </Text>
      ) : null}
      <Button
        size="sm"
        variant="secondary"
        accessibilityLabel={"Review evidence for " + node.title}
        accessibilityState={{ expanded }}
        onPress={() => setExpanded((value) => !value)}
      >
        {expanded ? "Hide evidence" : "Review evidence"}
      </Button>
      {launch && !dispatching ? (
        <Button size="sm" variant="outline" disabled={busy}
          accessibilityLabel={t("devices.pairedSwarm.runNamed", { title: node.title })}
          onPress={() => onDispatch(launch.id)}>
          {t("devices.pairedSwarm.run")}
        </Button>
      ) : null}
      {launch && dispatching ? (
        <View style={styles.details}>
          <Text style={styles.note}>
            {t("devices.pairedSwarm.startPrompt", {
              title: node.title, attempt: launch.attempt,
              host: pairedDestinationLabel(host.label?.trim() || t("devices.pairedSwarm.host"), host.serverId),
            })}
          </Text>
          <Button size="sm" disabled={busy} onPress={onConfirm}>{t("devices.pairedSwarm.confirmRun")}</Button>
          <Button size="sm" variant="secondary" disabled={busy} onPress={onDismiss}>{t("devices.pairedSwarm.leaveQueued")}</Button>
        </View>
      ) : null}
      {retry && !retrying ? (
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          accessibilityLabel={"Retry " + node.title}
          onPress={onRetry}
        >
          Retry node
        </Button>
      ) : null}
      {retry && retrying ? (
        <View style={styles.details}>
          <Text style={styles.note}>Queue another attempt for {node.title}? Check the previous outcome first. Retrying will not dispatch the work.</Text>
          <Button size="sm" disabled={busy} onPress={onConfirm}>
            Confirm retry
          </Button>
          <Button size="sm" variant="secondary" disabled={busy} onPress={onDismiss}>
            Keep failed attempt
          </Button>
        </View>
      ) : null}
      {expanded ? (
        <View style={styles.details}>
          <Text accessibilityRole="header" style={styles.heading}>
            Attempts
          </Text>
          {attempts.length ? (
            attempts.map((item) => (
              <View key={item.id}>
                <Text style={styles.note}>
                  Attempt {item.attempt}: {statusLabel(item.status)}
                </Text>
                {item.failureReason ? (
                  <Text selectable style={styles.note}>
                    {item.failureReason}
                  </Text>
                ) : null}
              </View>
            ))
          ) : (
            <Text style={styles.note}>No attempts yet.</Text>
          )}
          <Text accessibilityRole="header" style={styles.heading}>
            Artifacts
          </Text>
          {artifacts.length ? (
            artifacts.map((item) => (
              <View key={item.id} style={styles.details}>
                <Button
                  size="sm"
                  variant="secondary"
                  accessibilityLabel={"Inspect artifact " + item.title}
                  accessibilityState={{ expanded: artifactId === item.id }}
                  onPress={() =>
                    setArtifactId((previous) => (previous === item.id ? null : item.id))
                  }
                >
                  {item.title} ({item.kind})
                </Button>
                {artifactId === item.id ? (
                  <>
                    {attemptLabel(item.attemptId) ? (
                      <Text style={styles.note}>{attemptLabel(item.attemptId)}</Text>
                    ) : null}
                    <Text selectable style={styles.note}>
                      Provenance: {item.provenance}
                    </Text>
                    <Text selectable style={styles.note}>
                      Digest: {item.digest}
                    </Text>
                    <Text selectable style={styles.copy}>
                      {item.content ?? "This artifact has no saved content."}
                    </Text>
                  </>
                ) : null}
              </View>
            ))
          ) : (
            <Text style={styles.note}>No artifacts for this node.</Text>
          )}
          <Text accessibilityRole="header" style={styles.heading}>
            Evaluations
          </Text>
          {evaluations.length ? (
            evaluations.map((item) => (
              <View key={item.id} style={styles.details}>
                <Text style={styles.copy}>
                  {item.rubric}:{" "}
                  {item.overridden
                    ? "Overridden"
                    : item.passed
                    ? "Passed"
                    : item.blocking
                    ? "Failed (blocking)"
                    : "Failed"}
                </Text>
                {attemptLabel(item.attemptId) ? (
                  <Text style={styles.note}>{attemptLabel(item.attemptId)}</Text>
                ) : null}
                {item.score != null ? <Text style={styles.note}>Score: {item.score}</Text> : null}
                {item.reason ? (
                  <Text selectable style={styles.note}>
                    {item.reason}
                  </Text>
                ) : null}
              </View>
            ))
          ) : (
            <Text style={styles.note}>No evaluations for this node.</Text>
          )}
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  section: { width: "100%", gap: theme.spacing[3] },
  card: {
    width: "100%",
    gap: theme.spacing[2],
    padding: theme.spacing[3],
    backgroundColor: theme.colors.surface1,
    borderColor: theme.colors.border,
    borderWidth: 1,
    borderRadius: theme.borderRadius.md,
  },
  details: { gap: theme.spacing[2] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  copy: { color: theme.colors.foreground },
  input: {
    color: theme.colors.foreground, backgroundColor: theme.colors.surface1,
    borderColor: theme.colors.border, borderWidth: 1, borderRadius: theme.borderRadius.md,
    padding: theme.spacing[2],
  },
}));
