import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  WorkspaceExperimentControlResponseSchema,
  WorkspaceExperimentCreateResponseSchema,
  WorkspaceExperimentDecisionResponseSchema,
  WorkspaceExperimentInspectResponseSchema,
  WorkspaceExperimentListResponseSchema,
  type ExperimentSnapshot,
} from "@getpaseo/protocol/experiment";
import { randomUUID } from "expo-crypto";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Text, TextInput, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field } from "@/components/ui/form-field";
import { SheetAwareTextInput } from "@/components/ui/text-input/sheet-aware";
import { authorExperiment, BUILTIN_EVALUATOR, DEFAULT_EXPERIMENT_FORM, runReview } from "@/components/experiment-ledger";
import { SweepReview } from "@/components/experiment-sweep-review";
import type { RelayLink, RelayOperations, RelayRegistration, RelayWorkspace } from "./native-relay-link-contract";

import { PairedSwarms } from "./native-relay-swarms";
import { SharedMemorySearch } from "@/components/shared-memory-search";
import { PairedPackageInventory } from "@/components/paired-package-inventory";

type Props = { host: RelayRegistration; link: RelayLink; onBack: () => void };
const accessNotice = "Research is unavailable on this connection. Ask the workspace owner to grant access.";

function reviewError(mode: "research" | "reviews" | null, hostError: boolean) {
  const refresh = mode === "reviews" ? "Refresh reviews" : "Refresh Research";
  const message = hostError
    ? "The host reported an error while saving the review."
    : "The host did not confirm the review.";
  return new Error(`${message} Use ${refresh} to check the result before trying again.`);
}

export function NativeRelayWorkspace(props: Props & { grantCheckUntil?: number }) {
  const { registrationId, serverId, enabled } = props.host;
  return <WorkspaceDirectory key={JSON.stringify([registrationId, serverId, enabled])} {...props} />;
}

function WorkspaceDirectory({ host, link, onBack, grantCheckUntil }: Props & { grantCheckUntil?: number }) {
  const { t } = useTranslation();
  const [hostDetails, setHostDetails] = useState(false);
  const [workspace, select] = useState<RelayWorkspace | null>(null);
  const [workspaces, setWorkspaces] = useState<RelayWorkspace[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(true);
  const [checkingAccess, setCheckingAccess] = useState(false);
  const sequence = useRef(0);
  const load = useCallback(async (cursor?: string, initialUntil = 0) => {
    const seq = ++sequence.current;
    setBusy(true);
    setError(false);
    try {
      if (!host.enabled) throw new Error("Paired host disabled");
      const read = () => link({ op: "workspaces", registrationId: host.registrationId, cursor });
      let reply = await read();
      // Pairing can complete just before the host applies a workspace grant.
      for (const delay of [300, 700]) {
        if (seq !== sequence.current) return;
        if (cursor || !reply.ok || reply.result.nextCursor || reply.result.workspaces.length ||
            Date.now() + delay >= initialUntil) break;
        setCheckingAccess(true);
        await new Promise<void>(resolve => setTimeout(resolve, delay));
        if (seq !== sequence.current) return;
        if (Date.now() >= initialUntil) break;
        reply = await read();
      }
      if (!reply.ok) throw new Error("Workspace list unavailable");
      if (seq !== sequence.current) return;
      setWorkspaces(items => [...new Map([...(cursor ? items : []), ...reply.result.workspaces]
        .map(item => [item.id, item])).values()]);
      setNext(reply.result.nextCursor);
    } catch {
      if (seq === sequence.current) { setWorkspaces([]); setNext(null); setError(true); }
    } finally {
      if (seq === sequence.current) { setBusy(false); setCheckingAccess(false); }
    }
  }, [host.enabled, host.registrationId, link]);
  useEffect(() => {
    void load(undefined, grantCheckUntil);
    return () => { sequence.current += 1; };
  }, [grantCheckUntil, load]);

  return <View style={styles.section} testID="native-relay-workspaces">
    <Button variant="secondary" onPress={() => workspace ? select(null) : onBack()}>
      {t(workspace ? "devices.pairedSwarm.backToWorkspaces" : "devices.pairedSwarm.backToPairedHosts")}
    </Button>
    <Text accessibilityRole="header" style={styles.heading} numberOfLines={1}>
      {host.label?.trim() || t("devices.pairedSwarm.host")}
    </Text>
    {!workspace ? <>
      <Button size="sm" variant="secondary" accessibilityState={{ expanded: hostDetails }}
        onPress={() => setHostDetails(previous => !previous)}>
        {t(hostDetails ? "devices.pairedSwarm.hideHostDetails" : "devices.pairedSwarm.hostDetails")}
      </Button>
      {hostDetails ? <Text selectable style={styles.note}>
        {t("devices.hosts.join.server", { serverId: host.serverId })}
      </Text> : null}
    </> : null}
    {workspace ? <WorkspacePanels key={JSON.stringify([host.registrationId, host.serverId, host.enabled, workspace.id])}
      host={host} workspace={workspace} link={link} /> : <>
      <Text style={styles.heading}>Workspaces</Text>
      {workspaces.map(item => <Button key={item.id} variant="secondary" onPress={() => select(item)}>
        {item.name}
      </Button>)}
      {next ? <Button disabled={busy} variant="secondary" onPress={() => void load(next)}>More workspaces</Button> : null}
      {error ? <Text accessibilityRole="alert" style={styles.note}>The paired workspace list is unavailable.</Text> : null}
      {checkingAccess ? <Text accessibilityLiveRegion="polite" style={styles.note}>
        {t("devices.pairedSwarm.checkingWorkspaceAccess")}
      </Text> : null}
      {!busy && !error && workspaces.length === 0 ? <Text style={styles.note}>No workspaces available.</Text> : null}
      <Button disabled={busy} loading={busy} variant="secondary" onPress={() => void load()}>Refresh workspaces</Button>
    </>}
  </View>;
}

type ResearchRequest = RelayOperations["research"]["input"]["request"];
type Definition = ExperimentSnapshot["definition"];
type Run = ExperimentSnapshot["runs"][number];
type ReviewEntry = { experiment: Definition; runId: string };
const REVIEW_BATCH_SIZE = 6;

function pendingReview(snapshot: ExperimentSnapshot) {
  const run = snapshot.runs[0];
  return run && run.experimentId === snapshot.definition.id &&
    runReview(snapshot.definition, run, snapshot.attempts, snapshot.metrics, snapshot.artifacts).review
    ? run : undefined;
}

type PanelProps = Omit<Props, "onBack"> & { workspace: RelayWorkspace };

function WorkspacePanels(props: PanelProps) {
  const [epochs, setEpochs] = useState({ research: 0, swarms: 0, memory: 0, packages: 0 });
  function accessLost(source: keyof typeof epochs) {
    // Keep the refusal visible in its own panel; discard every other authorized view.
    setEpochs(previous => ({
      research: previous.research + Number(source !== "research"),
      swarms: previous.swarms + Number(source !== "swarms"),
      memory: previous.memory + Number(source !== "memory"),
      packages: previous.packages + Number(source !== "packages"),
    }));
  }
  const [form, setForm] = useState({ ...DEFAULT_EXPERIMENT_FORM });
  return <View style={styles.section}>
    <PairedResearch key={"research:" + epochs.research} {...props} form={form} setForm={setForm}
      invalidateSwarms={() => setEpochs(current => ({ ...current, swarms: current.swarms + 1 }))}
      onAccessLost={() => accessLost("research")} />
    <PairedSwarms {...props} invalidate={epochs.swarms} onAccessLost={() => accessLost("swarms")} />
    {props.host.enabled ? <>
      <SharedMemorySearch key={"memory:" + epochs.memory} link={props.link}
        registrationId={props.host.registrationId} workspaceId={props.workspace.id}
        onAccessLost={() => accessLost("memory")} />
      <PairedPackageInventory key={"packages:" + epochs.packages} link={props.link}
        registrationId={props.host.registrationId} workspaceId={props.workspace.id}
        onAccessLost={() => accessLost("packages")} />
    </> : null}
  </View>;
}

function PairedResearch({ host, workspace, link, form, setForm, invalidateSwarms, onAccessLost }: PanelProps & {
  form: typeof DEFAULT_EXPERIMENT_FORM;
  setForm: React.Dispatch<React.SetStateAction<typeof DEFAULT_EXPERIMENT_FORM>>;
  invalidateSwarms: () => void;
  onAccessLost: () => void;
}) {
  const [experiments, setExperiments] = useState<Definition[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<ExperimentSnapshot | null>(null);
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [accessLost, setAccessLost] = useState(false);
  const [error, setError] = useState("");
  const [pendingLaunch, setPendingLaunch] = useState(false);
  const [mode, setMode] = useState<"research" | "reviews" | null>(null);
  const [reviews, setReviews] = useState<ReviewEntry[]>([]);
  const [reviewedCount, setReviewedCount] = useState(0);
  const mounted = useRef(false);
  const inFlight = useRef(false);
  const decisionKeys = useRef(new Map<string, string>());
  const registrationId = host.registrationId;
  const workspaceId = workspace.id;
  const destination = { serverId: host.serverId, workspaceId };

  const call = useCallback(async (request: ResearchRequest) => {
    if (!host.enabled) throw new Error(accessNotice);
    const reply = await link({ op: "research", registrationId, request });
    if (!reply.ok) {
      if (request.type === "workspace.experiment.decision.request" &&
          (reply.error === "hostError" || reply.error === "uncertain")) {
        throw reviewError(mode, reply.error === "hostError");
      }
      throw new Error(reply.error === "uncertain"
        ? "The host did not confirm the action. Refresh before trying again." : accessNotice);
    }
    return reply.result;
  }, [host.enabled, link, mode, registrationId]);

  async function act(task: () => Promise<void>, clearAccess = false) {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setError("");
    try { await task(); }
    catch (failure) {
      if (!mounted.current) return;
      if (clearAccess || (failure instanceof Error && failure.message === accessNotice)) {
        setSnapshot(null);
        setExperiments(null);
        setReviews([]);
        setReviewedCount(0);
        setAccessLost(true);
        onAccessLost();
      } else {
        setError(failure instanceof Error ? failure.message : "The host did not confirm the action.");
      }
    } finally {
      inFlight.current = false;
      if (mounted.current) setBusy(false);
    }
  }

  async function listExperiments() {
    const requestId = randomUUID();
    const parsed = WorkspaceExperimentListResponseSchema.parse(await call({
      type: "workspace.experiment.list.request", workspaceId, requestId,
    })).payload;
    if (parsed.requestId !== requestId || parsed.workspaceId !== workspaceId ||
        parsed.experiments.some(item => item.workspaceId !== workspaceId ||
          item.targetHostId !== host.serverId)) throw new Error(accessNotice);
    return parsed.experiments;
  }

  async function refresh() {
    const items = await listExperiments();
    if (!mounted.current) return;
    setExperiments(items);
    setAccessLost(false);
    const current = items.find(item => item.id === selectedId);
    if (current) await inspect(current.id);
    else { setSelectedId(null); setSnapshot(null); }
  }

  async function reviewBatch(items: Definition[], offset: number) {
    const batch = items.slice(offset, offset + REVIEW_BATCH_SIZE);
    const found: ReviewEntry[] = [];
    // Read one bounded batch at a time rather than loading every run on entry.
    for (const experiment of batch) {
      if (!mounted.current) return;
      const data = await readExperiment(experiment.id);
      const run = pendingReview(data);
      if (run) found.push({ experiment, runId: run.id });
    }
    if (!mounted.current) return;
    setReviews(previous => offset === 0 ? found : [...previous, ...found]);
    setReviewedCount(offset + batch.length);
  }

  async function refreshReviews() {
    setSnapshot(null);
    setSelectedId(null);
    setReason("");
    setReviews([]);
    setReviewedCount(0);
    const items = await listExperiments();
    if (!mounted.current) return;
    await reviewBatch(items, 0);
    if (!mounted.current) return;
    setExperiments(items);
    setAccessLost(false);
  }

  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  function receiptKey(experimentId: string) {
    return "@pilsner:native-research-launch:" + JSON.stringify([registrationId, host.serverId, workspaceId, experimentId]);
  }

  async function readExperiment(experimentId: string) {
    const requestId = randomUUID();
    const parsed = WorkspaceExperimentInspectResponseSchema.parse(await call({
      type: "workspace.experiment.inspect.request", experimentId, requestId,
    })).payload;
    if (parsed.requestId !== requestId || parsed.definition.id !== experimentId ||
        parsed.definition.workspaceId !== workspaceId || parsed.definition.targetHostId !== host.serverId ||
        parsed.runs.some(run => run.experimentId !== experimentId)) throw new Error(accessNotice);
    return parsed;
  }

  async function inspect(experimentId: string) {
    const parsed = await readExperiment(experimentId);
    const pending = await AsyncStorage.getItem(receiptKey(experimentId));
    if (!mounted.current) return;
    setSnapshot(parsed);
    setSelectedId(experimentId);
    setPendingLaunch(Boolean(pending));
  }

  async function openReview(entry: ReviewEntry) {
    setSnapshot(null);
    setReason("");
    const parsed = await readExperiment(entry.experiment.id);
    if (!mounted.current) return;
    if (pendingReview(parsed)?.id !== entry.runId) {
      setReviews(items => items.filter(item => item.runId !== entry.runId));
      setError("This measurement no longer needs review. Refresh to check for new results.");
      return;
    }
    setSnapshot(parsed);
    setSelectedId(entry.experiment.id);
  }

  async function create() {
    const definition = authorExperiment(form, destination, "exp_" + randomUUID(), new Date().toISOString());
    const parsed = WorkspaceExperimentCreateResponseSchema.parse(await call({
      type: "workspace.experiment.create.request", definition, requestId: randomUUID(),
    })).payload.experiment;
    if (parsed.id !== definition.id || parsed.workspaceId !== workspaceId
        || parsed.targetHostId !== host.serverId) throw new Error("The host did not confirm the selected workspace.");
    if (!mounted.current) return;
    setExperiments(items => [parsed, ...(items ?? [])]);
    await inspect(parsed.id);
  }

  async function launch(experiment: Definition) {
    const key = receiptKey(experiment.id);
    const requestId = await AsyncStorage.getItem(key) ?? randomUUID();
    await AsyncStorage.setItem(key, requestId);
    if (!mounted.current) return;
    setPendingLaunch(true);
    const parsed = WorkspaceExperimentControlResponseSchema.parse(await call({
      type: "workspace.experiment.control.request", requestId, action: "launch",
      experimentId: experiment.id, targetHostId: host.serverId,
    })).payload;
    if (!parsed.accepted || parsed.experimentId !== experiment.id || parsed.run.id !== "exprun_" + requestId
        || parsed.run.experimentId !== experiment.id) throw new Error("The host did not confirm the launch receipt.");
    await AsyncStorage.removeItem(key);
    await inspect(experiment.id);
  }

  async function review(run: Run, decision: "keep" | "discard") {
    if (!snapshot || snapshot.runs[0]?.id !== run.id) return;
    const detail = runReview(snapshot.definition, run, snapshot.attempts, snapshot.metrics, snapshot.artifacts);
    if (!detail.review || (decision === "keep" && !detail.keep)) return;
    const sweepDigest = decision === "keep" ? detail.sweepDigest : undefined;
    const text = reason.trim();
    const key = JSON.stringify([run.id, run.revision, decision, text, sweepDigest]);
    const idempotencyKey = decisionKeys.current.get(key) ?? randomUUID();
    if (decisionKeys.current.size >= 32) decisionKeys.current.clear();
    decisionKeys.current.set(key, idempotencyKey);
    const requestId = randomUUID();
    const result = WorkspaceExperimentDecisionResponseSchema.safeParse(await call({
      type: "workspace.experiment.decision.request", requestId, runId: run.id,
      decision, reason: text, idempotencyKey, ...(sweepDigest ? { sweepDigest } : {}),
    }));
    if (!mounted.current) return;
    if (!result.success) throw reviewError(mode, false);
    const reply = result.data.payload;
    const parsed = reply.decision;
    if (reply.requestId !== requestId || parsed.runId !== run.id || parsed.decision !== decision || parsed.idempotencyKey !== idempotencyKey
        || parsed.reason !== text) throw reviewError(mode, false);
    if (run.id.startsWith("exprun_swarm_")) invalidateSwarms();
    decisionKeys.current.delete(key);
    if (mounted.current) setReason("");
    if (mode === "reviews") await refreshReviews();
    else await inspect(run.experimentId);
  }

  const input = (key: "title" | "objective" | "allowedPaths", label: string, maxLength: number) =>
    <Field label={label}><TextInput style={styles.input} accessibilityLabel={label} value={form[key]} maxLength={maxLength}
      multiline={key === "allowedPaths"} editable={!busy}
      onChangeText={value => setForm(previous => ({ ...previous, [key]: value }))} /></Field>;
  const current = snapshot?.definition;
  const run = snapshot?.runs[0];
  const active = run && ["draft", "preparing", "running", "evaluating", "paused"].includes(run.status);
  const detail = run && snapshot
    ? runReview(snapshot.definition, run, snapshot.attempts, snapshot.metrics, snapshot.artifacts) : undefined;

  return <View style={styles.section}>
    <Text style={styles.heading}>{workspace.name}</Text>
    {!mode ? <>
      <Button variant="secondary" onPress={() => { setMode("reviews"); void act(refreshReviews, true); }}>
        Needs you: Research reviews
      </Button>
      <Button variant="secondary" onPress={() => { setMode("research"); void act(refresh, true); }}>
        Open Research
      </Button>
    </> : <>
      <Button variant="secondary" disabled={busy} onPress={() => {
        setMode(null);
        setExperiments(null);
        setSnapshot(null);
        setSelectedId(null);
        setReviews([]);
        setReviewedCount(0);
        setReason("");
        setAccessLost(false);
        setError("");
      }}>Back to workspace options</Button>
      <Text accessibilityRole="header" style={styles.heading}>
        {mode === "reviews" ? "Needs you: Research reviews" : "Bounded experiments"}
      </Text>
      {mode === "reviews" ? <Button variant="secondary" disabled={busy} loading={busy}
        onPress={() => void act(refreshReviews, true)}>Refresh reviews</Button>
        : <Button variant="secondary" disabled={busy} loading={busy}
          onPress={() => void act(refresh, true)}>Refresh Research</Button>}
      {accessLost ? <Text accessibilityRole="alert" style={styles.note}>{accessNotice}</Text> : null}
      {error ? <Text accessibilityRole="alert" style={styles.note}>{error}</Text> : null}
      {experiments ? <>
        {mode === "reviews" ? <>
          <Text style={styles.note}>Review measured results for this paired workspace.</Text>
          {!busy && reviews.length === 0 ? <Text style={styles.note}>
            {reviewedCount < experiments.length ? "No reviews in the experiments checked so far." : "No measurements need review."}
          </Text> : null}
          {reviews.map(entry => <Button key={entry.runId} disabled={busy} variant="secondary"
            accessibilityLabel={"Review result for " + entry.experiment.title}
            onPress={() => void act(() => openReview(entry), true)}>{entry.experiment.title}</Button>)}
          {reviewedCount < experiments.length ? <Button disabled={busy} variant="secondary"
            onPress={() => void act(() => reviewBatch(experiments, reviewedCount), true)}>Check more experiments</Button> : null}
        </> : <>
          <Text style={styles.note}>Measure committed inputs with the source byte evaluator.</Text>
        {input("title", "Experiment title", 256)}
        {input("objective", "Experiment objective", 8192)}
        {input("allowedPaths", "Committed input paths (one per line)", 8192)}
        <Button disabled={busy} onPress={() => void act(create)}>Create experiment</Button>
        {experiments.map(item => <Button key={item.id} disabled={busy} variant="secondary"
          onPress={() => { setReason(""); void act(() => inspect(item.id), true); }}>{item.title}</Button>)}
        </>}
        {current ? <View key={current.id} style={styles.section}>
          <Text style={styles.heading}>{current.title}</Text>
          <Text style={styles.note}>{current.objective}</Text>
          <Text style={styles.note}>Baseline: {current.baselineCommit}</Text>
          {mode === "research" && current.evaluator.command === BUILTIN_EVALUATOR ? <Button
            disabled={busy || (Boolean(active) && !pendingLaunch)}
            onPress={() => void act(() => launch(current))}>{pendingLaunch ? "Retry launch receipt" : "Launch"}</Button> : null}
          {mode === "research" ? <Button disabled={busy} variant="secondary"
            onPress={() => void act(() => inspect(current.id), true)}>Refresh run ledger</Button> : null}
          {run ? <Text style={styles.note}>Run status: {run.status}</Text> : null}
          {snapshot?.metrics.filter(metric => metric.runId === run?.id).map(metric =>
            <Text key={metric.id} style={styles.note}>{metric.name}: {metric.value} ({metric.evaluatorVersion})</Text>)}
          {current.sweep && detail?.attempt?.sweepResult ? <View style={styles.trials}>
            <SweepReview plan={current.sweep} result={detail.attempt.sweepResult} metric={current.evaluator.metricName} />
          </View> : null}
          {run && detail?.review ? <View style={styles.section}>
            <Field label="Review reason">
              <SheetAwareTextInput style={styles.input} accessibilityLabel="Review reason" maxLength={2000}
                value={reason} onChangeText={setReason} editable={!busy} />
            </Field>
            <Button disabled={busy || !reason.trim() || !detail.keep} onPress={() => void act(() => review(run, "keep"))}>Keep result</Button>
            <Button disabled={busy || !reason.trim()} variant="secondary" onPress={() => void act(() => review(run, "discard"))}>Discard result</Button>
          </View> : null}
        </View> : null}
      </> : null}
    </>}
  </View>;
}

const styles = StyleSheet.create(theme => ({
  trials: { backgroundColor: "#202938", borderRadius: theme.borderRadius.md, padding: theme.spacing[3] },
  section: { width: "100%", gap: theme.spacing[3] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  input: {
    minHeight: 40, borderWidth: 1, borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.md, color: theme.colors.foreground, paddingHorizontal: theme.spacing[3],
  },
}));
