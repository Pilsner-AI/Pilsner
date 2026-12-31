import AsyncStorage from "@react-native-async-storage/async-storage";
import type { DaemonClient } from "@getpaseo/client";
import { useQueryClient } from "@tanstack/react-query";
import { randomUUID } from "expo-crypto";
import type { ExperimentDefinition, ExperimentRun, ExperimentSnapshot } from "@getpaseo/protocol/experiment";
import type { SwarmDefinition } from "@getpaseo/protocol/swarm";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ActivityIndicator, Modal, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { isHostRuntimeConnected, useHostRuntimeSnapshot, useHosts } from "@/runtime/host-runtime";

import { ExperimentScheduleForm } from "@/components/schedules/experiment-schedule-form";
import { schedulesQueryBaseKey } from "@/schedules/aggregated-schedules";
import { experimentScheduleEligible, isSwarmExperimentRun } from "@/schedules/experiment-schedule";
import { authorExperiment, BUILTIN_EVALUATOR, BUN_EVALUATOR_PREFIX, DEFAULT_EXPERIMENT_FORM, runReview, type ExperimentForm } from "./experiment-ledger";
import { boundMeasurementGraph } from "./paired-swarm-dispatch";
import { HubTargetDetails, parseHubTransfer } from "./swarm-hub-measurement";
import { ExperimentHistory } from "./experiment-history";
import { SweepReview } from "./experiment-sweep-review";
import { useExperimentWorkspaces } from "./use-experiment-workspaces";

type ReviewTarget = { subjectId: string; runId: string };
type Props = { serverId: string; workspaceId: string; visible: boolean; onClose: () => void; reviewTarget?: ReviewTarget };
type Destination = { serverId: string; workspaceId: string; label: string };
type Control = "launch" | "pause" | "resume" | "cancel" | "retry" | "emergencyStop";
type WorkspaceOption = { id: string; name: string };
type Selection = { hostId: string; workspaceId: string | null; experimentId: string | null };
const receiptPrefix = "@pilsner:experiment-launch:";
const selectionPrefix = "@pilsner:experiment-selection:";
const reviewUnavailable = "This measurement is no longer available for review.";
const activeStatuses = ["preparing", "running", "evaluating", "paused"];

function errorText(error: unknown, fallback: string): string {
  return error instanceof Error ? error.message : fallback;
}

function verifiedClient(snapshot: ReturnType<typeof useHostRuntimeSnapshot>, serverId: string) {
  if (!isHostRuntimeConnected(snapshot)) return null;
  const client = snapshot?.client;
  const info = client?.getLastServerInfoMessage();
  return client && info?.serverId === serverId && "experimentLaunchReceipts" in info && info.experimentLaunchReceipts === 1 ? client : null;
}

export function ExperimentsPanel({ serverId, workspaceId, visible, onClose, reviewTarget }: Props) {
  return (
    <Modal visible={visible} transparent animationType="fade" onRequestClose={onClose}>
      {visible ? (
        <View style={styles.backdrop}>
          <View style={styles.panel} accessibilityViewIsModal>
            <View style={styles.header}>
              <View style={styles.headerCopy}>
                <Text style={styles.eyebrow}>RESEARCH</Text>
                <Text style={styles.title}>{reviewTarget ? "Review experiment" : "Bounded experiments"}</Text>
                <Text style={styles.subtitle}>{reviewTarget ? "Review this measured run on its execution host." : "Schedule and review a run in a workspace on the selected host."}</Text>
              </View>
              <Pressable onPress={onClose} style={styles.close} accessibilityRole="button" accessibilityLabel="Close experiments"><Text style={styles.closeText}>×</Text></Pressable>
            </View>
            {reviewTarget ? <ExperimentReview
              key={JSON.stringify([serverId, workspaceId, reviewTarget.subjectId, reviewTarget.runId])}
              serverId={serverId} workspaceId={workspaceId} target={reviewTarget} />
              : <ExperimentDestinations key={JSON.stringify([serverId, workspaceId])} serverId={serverId} workspaceId={workspaceId} />}
          </View>
        </View>
      ) : null}
    </Modal>
  );
}

function ExperimentReview({ serverId, workspaceId, target }: Pick<Props, "serverId" | "workspaceId"> & {
  target: ReviewTarget;
}) {
  const snapshot = useHostRuntimeSnapshot(serverId);
  const host = useHosts().find((host) => host.serverId === serverId);
  const client = host ? verifiedClient(snapshot, serverId) : null;
  return <ScrollView contentContainerStyle={styles.content}>
    {client ? <RunLedger reviewTarget={target}
      destination={{ serverId, workspaceId, label: host?.label || serverId }}
      client={client} connectionEpoch={snapshot?.connectionEpoch} />
      : <Text accessibilityRole="alert" style={styles.error}>Reconnect to the original host to review this measurement.</Text>}
  </ScrollView>;
}

async function inspectReview(client: DaemonClient, destination: Pick<Destination, "serverId" | "workspaceId">, target: ReviewTarget) {
  const { serverId, workspaceId } = destination;
  const [workspace, snapshot] = await Promise.all([
    client.fetchWorkspace(workspaceId),
    client.inspectExperimentRun(target.subjectId, target.runId),
  ]);
  const { definition, runs, attempts, metrics, artifacts } = snapshot;
  const run = runs.find(({ id }) => id === target.runId);
  if (client.getLastServerInfoMessage()?.serverId !== serverId ||
      !workspace || workspace.id !== workspaceId || workspace.archivingAt ||
      definition.id !== target.subjectId || definition.workspaceId !== workspaceId ||
      (definition.targetHostId != null && definition.targetHostId !== serverId) ||
      snapshot.inspectedRunId !== target.runId || !run || run.experimentId !== definition.id ||
      runs.some((other) => other.id !== run.id && activeStatuses.includes(other.status)) ||
      [...attempts, ...metrics, ...artifacts].some((item) => item.runId !== run.id)) {
    throw new Error(reviewUnavailable);
  }
  const detail = runReview(definition, run, attempts, metrics, artifacts);
  const attempt = detail.attempt;
  if (!detail.review || !attempt || attempt.attempt !== run.attemptCount || attempt.decision != null ||
      !attempt.candidateRevision || attempt.metricValue == null) {
    throw new Error(reviewUnavailable);
  }
  return { snapshot: { ...snapshot, runs: [run] }, run, attempt, detail };
}

function ExperimentDestinations({ serverId, workspaceId }: Pick<Props, "serverId" | "workspaceId">) {
  const hosts = useHosts();
  const [selection, setSelection] = useState<Selection | null>(null);
  const hostId = selection?.hostId ?? serverId;
  const targetWorkspace = selection?.workspaceId ?? null;
  const selectionKey = selectionPrefix + JSON.stringify([serverId, workspaceId]);
  const [verifiedWorkspace, setVerifiedWorkspace] = useState<{
    client: DaemonClient; epoch?: number; workspace: WorkspaceOption;
  } | null>(null);
  const snapshot = useHostRuntimeSnapshot(hostId);
  const registered = hosts.some((host) => host.serverId === hostId);
  const client = registered ? verifiedClient(snapshot, hostId) : null;
  const hostName = (id: string) => {
    const label = hosts.find((host) => host.serverId === id)?.label;
    return label && hosts.filter((host) => host.label === label).length === 1 ? label : id;
  };
  const hostLabel = hostName(hostId);
  const epoch = snapshot?.connectionEpoch;
  const directory = useExperimentWorkspaces(hostId !== serverId ? client : null, epoch);
  const { workspaces } = directory;
  useEffect(() => {
    let current = true;
    void AsyncStorage.getItem(selectionKey).then((raw) => {
      const saved: Partial<Selection> | null = raw ? JSON.parse(raw) : null;
      if (current && typeof saved?.hostId === "string" &&
          (saved.workspaceId === null || typeof saved.workspaceId === "string") &&
          (saved.experimentId === null || typeof saved.experimentId === "string") &&
          (saved.hostId !== serverId || saved.workspaceId === workspaceId)) {
        setSelection({ hostId: saved.hostId, workspaceId: saved.workspaceId, experimentId: saved.experimentId });
      }
    }).catch(() => {}).finally(() => {
      if (current) setSelection((previous) => previous ?? { hostId: serverId, workspaceId, experimentId: null });
    });
    return () => { current = false; };
  }, [selectionKey, serverId, workspaceId]);

  function select(next: Selection) {
    setSelection(next);
    void AsyncStorage.setItem(selectionKey, JSON.stringify(next)).catch(() => {});
  }

  const [verificationError, setVerificationError] = useState<string | null>(null);
  const [verificationAttempt, recheckWorkspace] = useState(0);
  useEffect(() => {
    let current = true;
    setVerificationError(null);
    setVerifiedWorkspace(null);
    if (client && targetWorkspace && hostId !== serverId) {
      void client.fetchWorkspace(targetWorkspace).then((workspace) => {
        if (!current) return;
        if (!workspace || workspace.id !== targetWorkspace || workspace.archivingAt || workspace.background) {
          setVerificationError("The selected workspace is unavailable on this host. Choose another workspace.");
          return;
        }
        setVerifiedWorkspace({ client, epoch, workspace });
      }).catch((error) => {
        if (current) setVerificationError(errorText(error, "Could not verify the selected workspace"));
      });
    }
    return () => { current = false; };
  }, [client, epoch, hostId, serverId, targetWorkspace, verificationAttempt]);

  function selectHost(id: string) {
    if (hostId === id) return;
    select({ hostId: id, workspaceId: id === serverId ? workspaceId : null, experimentId: null });
  }

  if (!selection) return <ActivityIndicator color="#f1b24a" accessibilityLabel="Loading experiment destination" />;
  const workspace = verifiedWorkspace && verifiedWorkspace.client === client && verifiedWorkspace.epoch === epoch &&
    verifiedWorkspace.workspace.id === targetWorkspace ? verifiedWorkspace.workspace : null;
  const workspaceOptions = workspace && !workspaces.some(({ id }) => id === workspace.id) ? [workspace, ...workspaces] : workspaces;

  return <ScrollView contentContainerStyle={styles.content}>
    <Text style={styles.section}>Execution host</Text>
    <View style={styles.controls}>
      {hosts.map((host) => (
        <Pressable key={host.serverId} accessibilityRole="button" accessibilityState={{ selected: host.serverId === hostId }}
          onPress={() => selectHost(host.serverId)} style={[styles.tab, host.serverId === hostId && styles.tabSelected]}>
          <Text style={styles.tabText}>{host.serverId === serverId ? "Current host" : hostName(host.serverId)}</Text>
        </Pressable>
      ))}
    </View>
    {hostId !== serverId ? <View>
      <Text style={styles.section}>Workspace on {hostLabel}</Text>
      <View style={styles.controls}>{workspaceOptions.map((workspace) => (
        <Pressable key={workspace.id} accessibilityRole="button" accessibilityState={{ selected: workspace.id === targetWorkspace }}
          disabled={!client} onPress={() => {
            if (workspace.id !== targetWorkspace) select({ hostId, workspaceId: workspace.id, experimentId: null });
          }}
          style={[styles.tab, workspace.id === targetWorkspace && styles.tabSelected]}>
          <Text style={styles.tabText}>{workspace.name}</Text>
        </Pressable>
      ))}</View>
      {directory.loading ? <ActivityIndicator accessibilityLabel="Loading destination workspaces" color="#f1b24a" /> :
        directory.failed ? <>
          <Text accessibilityRole="alert" style={styles.error}>Could not load destination workspaces.</Text>
          <Button label="Retry workspace list" action={directory.load} />
        </> : directory.hasMore ? <Button label="Load more workspaces" action={directory.load} /> : null}
      {verificationError ? <><Text accessibilityRole="alert" style={styles.error}>{verificationError}</Text>
        <Button label="Check workspace again" action={() => recheckWorkspace((attempt) => attempt + 1)} /></> : null}
      {client && !targetWorkspace && !workspaces.length && !directory.failed && !directory.loading && !directory.hasMore
        ? <Text style={styles.hint}>No destination workspace was returned. Open a workspace directly on this host to manage its experiments.</Text> : null}
    </View> : null}
    {!client ? <Text style={styles.notice}>
      {!registered ? "The selected host is no longer in your connections. Choose another host."
        : isHostRuntimeConnected(snapshot)
        ? "This host does not support verified experiment launches."
        : "Reconnect to the selected host to manage its experiments."}
    </Text> : null}
    {targetWorkspace && (hostId === serverId || workspace || verifiedWorkspace?.workspace.id === targetWorkspace) && (
      <DestinationLedger
        key={JSON.stringify([hostId, targetWorkspace])}
        destination={{ serverId: hostId, workspaceId: targetWorkspace, label: hostLabel }}
        client={hostId === serverId || workspace ? client : null}
        connectionEpoch={epoch}
        selectedId={selection.experimentId}
        onSelect={(experimentId) => select({ hostId, workspaceId: targetWorkspace, experimentId })}
      />
    )}
  </ScrollView>;
}

function Field({ label, value, change, multiline, numeric, maxLength }: {
  label: string; value: string; change: (value: string) => void;
  multiline?: boolean; numeric?: boolean; maxLength?: number;
}) {
  return <View style={styles.field}>
    <Text style={styles.hint}>{label}</Text>
    <TextInput value={value} onChangeText={change} style={styles.input} accessibilityLabel={label}
      multiline={multiline} keyboardType={numeric ? "number-pad" : "default"} maxLength={maxLength}
      autoCapitalize="none" />
  </View>;
}

function Button({ label, action, disabled = false, danger = false, selected }: {
  label: string; action: () => void; disabled?: boolean; danger?: boolean; selected?: boolean;
}) {
  return <Pressable accessibilityRole="button" accessibilityState={{ disabled, selected }}
    disabled={disabled} onPress={action}
    style={[danger ? styles.danger : styles.button, selected && styles.tabSelected, disabled && styles.disabled]}>
    <Text style={styles.buttonText}>{label}</Text>
  </Pressable>;
}

function DestinationLedger({ destination, client, connectionEpoch, selectedId, onSelect }: {
  destination: Destination; client: DaemonClient | null; connectionEpoch?: number;
  selectedId: string | null; onSelect: (experimentId: string) => void;
}) {
  const [access, setAccess] = useState<"checking" | "allowed" | "unavailable">("checking");
  const [experiments, setExperiments] = useState<ExperimentDefinition[]>([]);
  const [form, setForm] = useState({ ...DEFAULT_EXPERIMENT_FORM });
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const busy = useRef(false);
  const generation = useRef(0);
  const selected = selectedId ? experiments.find((item) => item.id === selectedId) : experiments[0];
  const { serverId, workspaceId } = destination;
  const server = client?.getLastServerInfoMessage();
  const supportsSweeps = !!server && "experimentSweeps" in server && server.experimentSweeps === 1;
  const supportsBun = server?.serverId === serverId && server.features?.experimentBunEvaluator === true;
  const unavailableBun = form.evaluator === "bun" && !supportsBun;
  const createDisabled = !client || loading || (form.candidateMode === "sweep" && !supportsSweeps) || unavailableBun;

  useLayoutEffect(() => {
    setAccess("checking");
    return () => { generation.current += 1; busy.current = false; };
  }, [client, connectionEpoch, workspaceId, serverId]);

  useEffect(() => {
    let current = true;
    if (client) {
      setLoading(true); setError(null);
      void client.listExperiments(workspaceId).then(({ experiments: next }) => {
        if (current) {
          setExperiments(next.filter((item) => item.workspaceId === workspaceId));
          setAccess("allowed");
        }
      }).catch((error) => {
        if (current) {
          setAccess("unavailable");
          setError(errorText(error, "Could not load experiments"));
        }
      }).finally(() => { if (current) setLoading(false); });
    }
    return () => { current = false; };
  }, [client, workspaceId, connectionEpoch]);

  const field = (key: keyof ExperimentForm, label: string, options?: { multiline?: boolean; numeric?: boolean; maxLength?: number }) =>
    <Field key={key} label={label} value={form[key]} change={(value) => setForm((current) => ({ ...current, [key]: value }))} {...options} />;

  async function create() {
    if (!client || access !== "allowed" || createDisabled || busy.current) return;
    const scope = generation.current;
    busy.current = true;
    setLoading(true); setError(null);
    try {
      const definition = authorExperiment(form, destination, "exp_" + randomUUID(), new Date().toISOString());
      const { experiment } = await client.createExperiment(definition);
      if (generation.current !== scope) return;
      if (experiment.id !== definition.id || experiment.workspaceId !== workspaceId || experiment.targetHostId !== serverId) {
        throw new Error("The selected host did not confirm the experiment destination.");
      }
      setExperiments((items) => [experiment, ...items.filter((item) => item.id !== experiment.id)]);
      onSelect(experiment.id);
    } catch (error) {
      if (generation.current === scope) setError(errorText(error, "Could not create experiment"));
    } finally {
      if (generation.current === scope) { busy.current = false; setLoading(false); }
    }
  }

  return <>
    {client && error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
    {client && loading ? <ActivityIndicator color="#f1b24a" accessibilityLabel="Loading experiments" /> : null}
    {client && access === "unavailable" ? <Text style={styles.notice}>Research is unavailable on this connection. Ask the workspace owner to grant access.</Text> : null}
    {access === "allowed" && client ? <>
    <View style={styles.builder}>
      <Text accessibilityRole="header" style={styles.section}>Create an experiment</Text>
      {field("title", "Experiment title", { maxLength: 256 })}
      {field("objective", "Experiment objective", { multiline: true, maxLength: 8192 })}
      {field("hypothesis", "Hypothesis (optional)", { multiline: true, maxLength: 8192 })}
      {field("baseline", "Baseline (HEAD or full commit)", { maxLength: 64 })}
      {field("allowedPaths", "Committed input paths (one per line)", { multiline: true })}
      {form.candidateMode === "sweep" && !supportsSweeps ? <View style={styles.field}>
        <Text accessibilityRole="alert" style={styles.notice}>This host cannot run the saved sweep. Reconnect to a compatible host or switch to one measurement.</Text>
        <Button label="Measure current commit" action={() => setForm(current => ({ ...current, candidateMode: "single" }))} />
      </View> : null}
      {supportsSweeps ? <>
        <Text accessibilityRole="header" style={[styles.section, styles.field]}>Candidates</Text>
        <View style={styles.controls}>
          <Button label="Current commit" selected={form.candidateMode === "single"}
            action={() => setForm(current => ({ ...current, candidateMode: "single" }))} />
          <Button label="Parameter sweep" selected={form.candidateMode === "sweep"}
            action={() => setForm(current => ({ ...current, candidateMode: "sweep",
              sweepPath: current.sweepPath || current.allowedPaths.split("\n")[0].trim() }))} />
        </View>
        {form.candidateMode === "sweep" ? <>
          <Text style={styles.hint}>Test one change at a time in isolated copies of a committed file. The original and all alternatives share one attempt's time budget.</Text>
          {field("sweepPath", "File to vary", { maxLength: 512 })}
          {field("sweepFind", "Exact text to replace", { maxLength: 256 })}
          <Text style={styles.hint}>This text must appear exactly once. Spaces are significant.</Text>
          {field("sweepReplacements", "Alternatives (one per line)", { multiline: true, maxLength: 3084 })}
          <Text style={styles.hint}>Enter up to 12 alternatives. The file, original text and alternatives are saved in this workspace.</Text>
        </> : null}
      </> : null}
      <Text accessibilityRole="header" style={[styles.section, styles.field]}>Evaluator</Text>
      <View style={styles.controls}>
        <Button label="Source bytes" selected={form.evaluator === "builtin"}
          action={() => setForm((current) => ({ ...current, evaluator: "builtin" }))} />
        <Button label="Python evaluator" selected={form.evaluator === "python"}
          action={() => setForm((current) => ({ ...current, evaluator: "python" }))} />
        {supportsBun ? <Button label="Bun evaluator" selected={form.evaluator === "bun"}
          action={() => setForm((current) => ({ ...current, evaluator: "bun" }))} /> : null}
      </View>
      {unavailableBun ? <Text accessibilityRole="alert" style={styles.notice}>Bun evaluation is unavailable on this connection. Select another evaluator or reconnect as the owner of a host with Bun installed.</Text> : null}
      {form.evaluator === "builtin" ? <Text style={styles.hint}>Counts the bytes in the committed inputs. Lower is better.</Text> : <>
        {form.evaluator === "bun" ? field("bunPath", "Protected Bun file (.js or .ts)", { maxLength: 512 })
          : field("pythonPath", "Protected Python file")}
        <Text style={styles.hint}>The script runs with read-only committed inputs. It must print one finite JSON number.</Text>
        {field("metric", "Metric name")}
        <View style={styles.controls}>
          <Button label="Lower is better" selected={form.direction === "lowerIsBetter"}
            action={() => setForm((current) => ({ ...current, direction: "lowerIsBetter" }))} />
          <Button label="Higher is better" selected={form.direction === "higherIsBetter"}
            action={() => setForm((current) => ({ ...current, direction: "higherIsBetter" }))} />
        </View>
      </>}
      {field("version", "Evaluator version", { maxLength: 256 })}
      {field("target", "Target (optional)")}
      {field("tolerance", "Tolerance (optional)")}
      <Text style={styles.hint}>Leave the target blank to review the measured result manually.</Text>
      <Text accessibilityRole="header" style={[styles.section, styles.field]}>Run budget</Text>
      {field("wallClockSeconds", "Wall clock seconds", { numeric: true })}
      {field("computeSeconds", "Compute seconds", { numeric: true })}
      {field("maxAttempts", "Maximum attempts", { numeric: true })}
      {field("maxArtifactBytes", "Maximum artifact bytes", { numeric: true })}
      <Pressable disabled={createDisabled} onPress={() => void create()} style={[styles.primary, createDisabled && styles.disabled]} accessibilityRole="button">
        <Text style={styles.primaryText}>Create experiment</Text>
      </Pressable>
    </View>
    {experiments.length ? <ScrollView horizontal contentContainerStyle={styles.tabs}>{experiments.map((item) => (
      <Pressable key={item.id} onPress={() => onSelect(item.id)} accessibilityRole="button"
        accessibilityState={{ selected: selected?.id === item.id }} style={[styles.tab, selected?.id === item.id && styles.tabSelected]}>
        <Text style={styles.tabText}>{item.title}</Text>
      </Pressable>
    ))}</ScrollView> : null}
    {selected ? <RunLedger key={selected.id} experiment={selected} destination={destination} client={client} connectionEpoch={connectionEpoch} />
      : <Text style={styles.empty}>{experiments.length ? "Choose an experiment to view its run ledger." : "Create an experiment to start a run ledger."}</Text>}
    </> : null}
  </>;
}

export function ResearchPlacementOffer({ client, definition, disabled, hubHost }: {
  client: DaemonClient; definition: Pick<ExperimentDefinition, "id" | "workspaceId">; disabled: boolean;
  hubHost?: { id: string; label: string };
}) {
  const [open, setOpen] = useState(false);
  const [source, setSource] = useState("");
  const [device, setDevice] = useState("");
  const [transferText, setTransferText] = useState("");
  const [offers, setOffers] = useState<Awaited<ReturnType<DaemonClient["listOwnedResearchOffers"]>> | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const scope = { workspaceId: definition.workspaceId, experimentId: definition.id };
  const valid = /^[A-Za-z0-9_-]{1,128}$/;
  const transfer = hubHost ? parseHubTransfer(transferText.trim()) : null;
  const reviewedHub = transfer && transfer.hostId === hubHost?.id && transfer.workspaceId === definition.workspaceId &&
    transfer.experimentId === definition.id && transfer.expiresMs > Date.now() ? transfer : null;
  useEffect(() => {
    if (!open) return;
    let current = true;
    setOffers(null);
    const read = hubHost ? client.listOwnedResearchOffers(definition.workspaceId, definition.id, true)
      : client.listOwnedResearchOffers(definition.workspaceId, definition.id);
    void read.then((items) => {
      if (current) setOffers(items);
    }).catch((err: unknown) => {
      if (current) setError(errorText(err, "Current Research offers could not be loaded."));
    });
    return () => { current = false; };
  }, [client, definition.workspaceId, definition.id, hubHost?.id, open, refresh]);
  async function change(binding?: string) {
    if (disabled || busy || !binding && (!valid.test(source.trim()) || !valid.test(device.trim()) ||
        hubHost && !reviewedHub)) return;
    setBusy(true);
    setError(null);
    try {
      if (binding) {
        const input = { ...scope, action: "revoke" as const, binding };
        if (hubHost) await client.manageResearchOffer(input, true);
        else await client.manageResearchOffer(input);
      } else {
        const expiresMs = Math.min(Date.now() + 15 * 60_000, reviewedHub?.expiresMs ?? Infinity);
        const input = { ...scope, action: "offer" as const, sourceHostId: source.trim(), deviceId: device.trim(), expiresMs };
        if (reviewedHub) {
          const { hostId: _host, experimentId: _experiment, ...pin } = reviewedHub;
          await client.manageResearchOffer(input, pin);
          setTransferText("");
        } else await client.manageResearchOffer(input);
        setSource("");
        setDevice("");
      }
    } catch (err) {
      setError(errorText(err, "The Research offer could not be confirmed."));
    } finally { setBusy(false); setRefresh((count) => count + 1); }
  }
  return <View>
    <Button label={hubHost ? (open ? "Hide paired Hub offers" : "Manage paired Hub offers")
      : open ? "Hide paired Research offers" : "Manage paired Research offers"}
      disabled={disabled} action={() => setOpen(!open)} />
    {open ? <View style={styles.card}>
      <Text style={styles.hint}>Allow one run of this experiment from an enrolled source. The offer expires after 15 minutes. You still review the result here.</Text>
      <Text accessibilityRole="header" style={styles.section}>Current Research offers</Text>
      {offers?.length === 0 ? <Text style={styles.hint}>No current offers for this experiment.</Text> : null}
      {offers?.map((offer, index) => <View key={offer.binding} style={styles.card}>
        <Text style={styles.hint}>Source host: {offer.sourceHostId}</Text>
        <Text style={styles.hint}>Paired device: {offer.deviceId}</Text>
        {offer.hubRunId ? <Text selectable style={styles.hint}>Hub run: {offer.hubRunId}</Text> : null}
        <Text style={styles.hint}>{offer.uncertain ? "Reserved; no destination receipt is confirmed."
          : offer.admitted ? "Admitted; the result can still be blocked."
          : "Unused; expires " + new Date(offer.expiresMs).toLocaleTimeString() + "."}</Text>
        {offer.uncertain ? <Text accessibilityRole="alert" style={styles.hint}>
          Hub claim unconfirmed. Check the Hub run and this Research ledger. If there is no receipt, revoke this offer and stop the source attempt. Do not send this transfer again.
        </Text> : null}
        <Button label={"Revoke offer " + (index + 1) + " for " + offer.sourceHostId}
          danger disabled={disabled || busy} action={() => void change(offer.binding)} />
      </View>)}
      <Button label="Refresh Research offers" disabled={disabled || busy} action={() => {
        setError(null); setRefresh((count) => count + 1);
      }} />
      {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
      <Field label="Source host ID" value={source} change={setSource} maxLength={128} />
      <Field label="Paired device ID" value={device} change={setDevice} maxLength={128} />
      {hubHost ? <>
        <Field label="Exact Hub Research transfer" value={transferText} change={setTransferText} multiline maxLength={4096} />
        {reviewedHub ? <HubTargetDetails target={reviewedHub} host={hubHost} /> : null}
      </> : null}
      <Button label="Confirm one-use Research offer"
        disabled={disabled || busy || !valid.test(source.trim()) || !valid.test(device.trim()) || !!hubHost && !reviewedHub}
        action={() => void change()} />
    </View> : null}
  </View>;
}

function RunLedger({ experiment, reviewTarget, destination, client, connectionEpoch }: {
  destination: Destination; client: DaemonClient | null; connectionEpoch?: number;
} & ({ experiment: ExperimentDefinition; reviewTarget?: never } | { experiment?: never; reviewTarget: ReviewTarget })) {
  const queryClient = useQueryClient();
  const [showSchedule, setShowSchedule] = useState(false);
  const [scheduled, setScheduled] = useState(false);
  const [snapshot, setSnapshot] = useState<ExperimentSnapshot | null>(null);
  const [comparison, setComparison] = useState<ExperimentSnapshot | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const pendingReceipt = useRef<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pollError, setPollError] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const generation = useRef(0);
  const refresh = useRef<(() => void) | null>(null);
  const [confirmation, setConfirmation] = useState<{ action: Control; run?: ExperimentRun } | null>(null);
  const [decisionReasons, setDecisionReasons] = useState<Partial<Record<string, string>>>({});
  const decisionKeys = useRef(new Map<string, string>());
  const [swarms, setSwarms] = useState<{ id: string; title: string }[] | null>(null);
  const [attached, setAttached] = useState<string | null>(null);
  const [createdSwarm, setCreatedSwarm] = useState<string | null>(null);
  const draftSwarmId = useRef<string | null>(null);
  const experimentId = reviewTarget ? reviewTarget.subjectId : experiment.id;
  const reviewRunId = reviewTarget?.runId;
  const [confirmed, setConfirmed] = useState<"keep" | "discard" | null>(null);
  const targetHostId = experiment?.targetHostId;
  const receiptKey = receiptPrefix + JSON.stringify([destination.serverId, destination.workspaceId, experimentId]);
  const { serverId, workspaceId } = destination;

  useLayoutEffect(() => {
    setReady(false);
    setConfirmed(null);
    setSnapshot(null);
    setComparison(null);
    setConfirmation(null);
    setBusy(false);
    setSwarms(null);
    setCreatedSwarm(null);
    setAttached(null);
    setShowSchedule(false);
    setScheduled(false);
    return () => { generation.current += 1; inFlight.current = false; };
  }, [client, connectionEpoch, experimentId, reviewRunId, serverId, workspaceId]);

  useEffect(() => {
    if (!client || confirmed) return;
    const scope = generation.current;
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let polling = false;
    let receiptLoaded = false;
    let queued = false;
    const valid = () => current && scope === generation.current;
    const poll = async () => {
      if (!valid()) return;
      if (polling) { queued = true; return; }
      if (inFlight.current) {
        timer = setTimeout(() => void poll(), 800);
        return;
      }
      polling = true;
      clearTimeout(timer);
      let interval = 5000;
      try {
        if (reviewRunId !== undefined) {
          const latest = await inspectReview(client, { serverId, workspaceId }, { subjectId: experimentId, runId: reviewRunId });
          if (!valid() || inFlight.current) return;
          setSnapshot(latest.snapshot);
          setReady(true);
          setPollError(null);
          return;
        }
        const [latest, receipt] = await Promise.all([
          client.inspectExperiment(experimentId),
          receiptLoaded ? Promise.resolve(pendingReceipt.current) : AsyncStorage.getItem(receiptKey),
        ]);
        if (!valid() || inFlight.current) return;
        if (latest.definition.id !== experimentId || latest.definition.workspaceId !== workspaceId ||
            latest.definition.targetHostId !== targetHostId ||
            latest.runs.some((run) => run.experimentId !== experimentId)) {
          throw new Error("The experiment destination changed. Reopen the experiment to continue.");
        }
        receiptLoaded = true;
        pendingReceipt.current = receipt;
        setPending(receipt);
        if (receipt && latest.runs.some((run) => run.id === "exprun_" + receipt)) {
          await AsyncStorage.removeItem(receiptKey);
          if (!valid()) return;
          pendingReceipt.current = null;
          setPending(null);
          setError(null);
        }
        setSnapshot(latest);
        setReady(true);
        setPollError(null);
        if (latest.runs.some(({ status }) => ["preparing", "running", "evaluating"].includes(status))) interval = 1000;
      } catch (error) {
        if (valid()) {
          setReady(false);
          setComparison(null);
          if (reviewRunId !== undefined) setSnapshot(null);
          setPollError(reviewRunId !== undefined ? reviewUnavailable : errorText(error, "Could not refresh the run ledger"));
        }
      } finally {
        polling = false;
        if (valid()) {
          timer = setTimeout(() => void poll(), queued ? 0 : interval);
          queued = false;
        }
      }
    };
    refresh.current = () => { clearTimeout(timer); void poll(); };
    void poll();
    return () => { current = false; clearTimeout(timer); refresh.current = null; };
  }, [client, connectionEpoch, experimentId, reviewRunId, serverId, workspaceId, targetHostId, receiptKey, confirmed]);

  if (reviewTarget && confirmed) return <View style={styles.card}>
    <Text accessibilityLiveRegion="polite" style={styles.section}>
      {confirmed === "keep" ? "Measurement kept" : "Measurement discarded"}
    </Text>
    <Text selectable style={styles.hint}>Run receipt: {reviewRunId}</Text>
  </View>;
  const definition = snapshot?.definition ?? experiment;
  if (!definition) return <View style={styles.card}>
    {error || pollError ? <>
      <Text accessibilityRole="alert" style={styles.error}>{error ?? pollError}</Text>
      <Button label="Check measurement again" action={() => refresh.current?.()} />
    </> : <ActivityIndicator color="#f1b24a" accessibilityLabel="Loading measurement" />}
  </View>;
  const currentDefinition = definition;
  const hostBound = currentDefinition.targetHostId === destination.serverId;
  const supported = !!reviewTarget || currentDefinition.topology === "local" && (hostBound || currentDefinition.targetHostId === null);
  const runs = snapshot?.runs ?? [];
  const active = runs.some((run) => activeStatuses.includes(run.status));
  const server = client?.getLastServerInfoMessage();
  const evaluatorCommand = currentDefinition.evaluator.command;
  const isBun = evaluatorCommand.startsWith(BUN_EVALUATOR_PREFIX);
  const protectedEvaluator = isBun ? "Bun" : evaluatorCommand.startsWith("python3 ") ? "Python" : null;
  const unavailableBun = isBun && (server?.serverId !== destination.serverId || server.features?.experimentBunEvaluator !== true);
  const canCreateMeasurement = server?.serverId === destination.serverId && server.localCredentialAuth === true &&
    server.pairedSwarmRunCreation === 1 && currentDefinition.ownerId === "local-owner" && hostBound &&
    currentDefinition.evaluator.command === BUILTIN_EVALUATOR && !currentDefinition.sweep &&
    currentDefinition.budget.providerBudgetCents === 0 && currentDefinition.topology === "local";
  const offerEligible = server?.serverId === destination.serverId &&
    currentDefinition.ownerId === "local-owner" && hostBound && currentDefinition.topology === "local" &&
    evaluatorCommand === BUILTIN_EVALUATOR && currentDefinition.budget.providerBudgetCents === 0 &&
    !currentDefinition.providerAllowlist.length && !currentDefinition.sweep;
  const recurringAllowed = client?.getLastServerInfoMessage()?.features?.experimentSchedules === true &&
    experimentScheduleEligible(currentDefinition, destination.serverId, destination.workspaceId);


  async function act(task: (session: DaemonClient, current: () => boolean) => Promise<void>) {
    if (!client || !ready || !supported || inFlight.current) return;
    const scope = generation.current;
    const current = () => generation.current === scope;
    inFlight.current = true; setBusy(true); setError(null);
    try { await task(client, current); }
    catch (error) { if (current()) setError(errorText(error, "The selected host did not confirm the request.")); }
    finally {
      if (current()) {
        inFlight.current = false;
        setBusy(false);
        refresh.current?.();
      }
    }
  }

  function createMeasurementSwarm() {
    if (reviewTarget || !canCreateMeasurement || createdSwarm) return;
    void act(async (session, current) => {
      const now = new Date().toISOString();
      const { workspaceId, serverId } = destination;
      const { title, budget } = currentDefinition;
      // Reuse the same identity after an uncertain write; never create a second template on retry.
      const id = draftSwarmId.current ??= "swarm_" + randomUUID();
      const definition: SwarmDefinition = {
        id, workspaceId, ownerId: "local-owner", title, createdAt: now, updatedAt: now,
        autoApproveThrough: 1, evaluatorRequired: false,
        budget: { wallClockSeconds: Math.min(86400, budget.wallClockSeconds), providerBudgetCents: 0,
          maxParallel: 1, maxChildren: 64, maxDepth: 16 },
        nodes: [{ id: "measure", title, kind: "experiment", topology: "local", hostId: serverId,
          experimentId: currentDefinition.id, riskClass: "r1", dependsOn: [], requiredArtifacts: [],
          maxAttempts: Math.min(3, budget.maxAttempts) }],
      };
      const requestId = randomUUID();
      let graph: SwarmDefinition;
      try {
        const result = await session.createSwarm(definition, requestId);
        if (result.requestId !== requestId) throw new Error("The host returned a different creation receipt.");
        graph = result.swarm;
      } catch (cause) {
        if (!current()) return;
        const existing = await session.listSwarms(workspaceId);
        const saved = existing.swarms.find(item => item.id === id);
        if (!saved) throw cause;
        graph = saved;
      }
      if (graph.id !== id || graph.workspaceId !== workspaceId || graph.title !== title ||
          !boundMeasurementGraph(graph, serverId) || graph.nodes.length !== 1 ||
          graph.nodes[0].experimentId !== currentDefinition.id || graph.budget.providerBudgetCents !== 0) {
        throw new Error("The host did not confirm the measurement workflow. Check Swarms before trying again.");
      }
      if (current()) { setCreatedSwarm(graph.title); setSwarms(null); }
    });
  }

  function control(action: Control, run?: ExperimentRun) {
    if (reviewTarget) return;
    if (run && isSwarmExperimentRun(run.id) && (action === "pause" || action === "resume" || action === "retry")) return;
    setConfirmation(null);
    void act(async (session, current) => {
      const requestId = action === "launch" && hostBound ? (pendingReceipt.current ?? randomUUID()) : undefined;
      if (requestId) {
        await AsyncStorage.setItem(receiptKey, requestId);
        if (!current()) return;
        pendingReceipt.current = requestId;
        setPending(requestId);
      }
      const request = {
        experimentId: experimentId, action, requestId,
        ...(run ? { runId: run.id, expectedRevision: run.revision } : {}),
        ...(hostBound ? { targetHostId: destination.serverId } : {}),
      };
      const result = await session.controlExperiment(request);
      if (!result.accepted || result.run.experimentId !== experimentId ||
          (run && result.run.id !== run.id) || (requestId && result.run.id !== "exprun_" + requestId)) {
        throw new Error("The selected host did not confirm this run.");
      }
      if (requestId && current()) {
        await AsyncStorage.removeItem(receiptKey);
        if (current()) { pendingReceipt.current = null; setPending(null); }
      }
      if (current()) setSnapshot((previous) => previous && {
        ...previous, runs: [result.run, ...previous.runs.filter((item) => item.id !== result.run.id)],
      });
    });
  }

  function requestControl(action: Control, run?: ExperimentRun) {
    const starts = action === "launch" || action === "resume" || action === "retry";
    if (starts && unavailableBun) return;
    if (starts && protectedEvaluator) {
      setConfirmation({ action, run });
    } else {
      control(action, run);
    }
  }

  function decide(run: ExperimentRun, decision: "keep" | "discard", sweepDigest?: string) {
    const reason = (decisionReasons[run.id] ?? "").trim();
    if (!reason) return;
    if (currentDefinition.sweep && decision === "keep" && !sweepDigest) return;
    const key = JSON.stringify([run.id, run.revision, decision, reason, sweepDigest]);
    const idempotencyKey = decisionKeys.current.get(key) ?? randomUUID();
    if (!decisionKeys.current.has(key) && decisionKeys.current.size >= 64) {
      const oldest = decisionKeys.current.keys().next().value;
      if (oldest !== undefined) decisionKeys.current.delete(oldest);
    }
    decisionKeys.current.set(key, idempotencyKey);
    void act(async (session, current) => {
      if (reviewTarget) {
        const shown = snapshot && runReview(snapshot.definition, run, snapshot.attempts, snapshot.metrics, snapshot.artifacts);
        // Decide by run ID only after the host confirms the measurement still matches what was shown.
        const latest = await inspectReview(session, destination, reviewTarget).catch(() => null);
        if (!current()) return;
        if (!latest || !shown?.attempt || latest.run.revision !== run.revision ||
            latest.attempt.id !== shown.attempt.id || latest.attempt.candidateRevision !== shown.attempt.candidateRevision ||
            latest.attempt.metricValue !== shown.attempt.metricValue ||
            (decision === "keep" && (!latest.detail.keep || latest.detail.sweepDigest !== sweepDigest))) {
          setReady(false);
          setSnapshot(null);
          setDecisionReasons({});
          setPollError(reviewUnavailable);
          return;
        }
      }
      const request = { runId: run.id, decision, reason, idempotencyKey, ...(sweepDigest ? { sweepDigest } : {}) };
      const result = await session.decideExperiment(request);
      if (result.decision.runId !== run.id || result.decision.decision !== decision ||
          result.decision.idempotencyKey !== idempotencyKey || result.decision.reason !== reason) {
        throw new Error("The selected host did not confirm this review.");
      }
      if (current()) {
        if (reviewTarget) setConfirmed(decision);
        decisionKeys.current.delete(key);
        setDecisionReasons((reasons) => ({ ...reasons, [run.id]: undefined }));
        setReady(false);
      }
    });
  }

  const disabled = !client || !ready || !supported || busy;
  const progress = runs.some(({ status }) => ["preparing", "running", "evaluating"].includes(status));
  return <View style={styles.card}>
    <Text accessibilityRole="header" style={styles.section}>{currentDefinition.title}</Text>
    {reviewTarget ? <Text style={styles.hint}>Host: {destination.label}</Text> : null}
    {error || pollError ? <Text accessibilityRole="alert" style={styles.error}>{error ?? pollError}</Text> : null}
    {!reviewTarget ? <>
      <Text style={styles.hint}>{currentDefinition.objective}</Text>
      {currentDefinition.hypothesis ? <Text style={styles.hint}>Hypothesis: {currentDefinition.hypothesis}</Text> : null}
      <Text style={styles.hint}>Host: {destination.label}</Text>
      <Text selectable style={styles.hint}>Baseline: {currentDefinition.baselineCommit}</Text>
      <Text selectable style={styles.hint}>Evaluator: {currentDefinition.evaluator.command} ({currentDefinition.evaluator.version})</Text>
      <Text style={styles.hint}>Inputs: {currentDefinition.allowedPaths.join(", ")}</Text>
      {currentDefinition.sweep ? <Text style={styles.hint}>Parameter sweep: {currentDefinition.sweep.path} | Original plus {currentDefinition.sweep.replacements.length} alternatives</Text> : null}
      <Text style={styles.hint}>{currentDefinition.evaluator.targetValue == null ? "Manual review" : "Target: " + currentDefinition.evaluator.targetValue + " (tolerance " + (currentDefinition.evaluator.tolerance ?? "0") + ")"}</Text>
      {!supported ? <Text style={styles.notice}>This experiment requires a destination adapter.</Text> : null}
      {unavailableBun ? <Text style={styles.notice}>Reconnect as the owner of a host with Bun installed to run this evaluator.</Text> : null}
      {pending ? <Text style={styles.notice}>Waiting for the launch receipt from {destination.label}. Retrying uses the same run identity.</Text> : null}
      <View style={styles.controls}>
        <Button label={pending ? "Retry launch receipt" : "Launch"} disabled={disabled || unavailableBun || (active && !pending)}
          action={() => requestControl("launch")} />
        {recurringAllowed ? <Button label="Schedule experiment" disabled={disabled} action={() => { setShowSchedule(!showSchedule); setScheduled(false); }} /> : null}
        <Button label="Refresh run ledger" disabled={!client || busy} action={() => refresh.current?.()} />
        {canCreateMeasurement && !createdSwarm ? <Button label="Create swarm from this experiment"
          disabled={disabled} action={createMeasurementSwarm} /> : null}
        {!isBun ? <Button label="Add to swarm" disabled={disabled} action={() => void act(async (session, current) => {
          const result = await session.listSwarms(destination.workspaceId);
          if (current()) setSwarms(result.swarms.filter(({ workspaceId }) => workspaceId === destination.workspaceId));
        })} /> : null}
      </View>
      {offerEligible && server?.managedResearchOffer === 1 && client ? <ResearchPlacementOffer
        key={JSON.stringify([destination.serverId, destination.workspaceId, currentDefinition.id, connectionEpoch])}
        client={client} definition={currentDefinition} disabled={disabled} /> : null}
      {offerEligible && server?.managedHubResearchOffer === 1 && client ? <ResearchPlacementOffer
        key={JSON.stringify([destination.serverId, destination.workspaceId, currentDefinition.id, connectionEpoch, "hub"])}
        client={client} definition={currentDefinition} disabled={disabled} hubHost={{ id: destination.serverId, label: destination.label }} /> : null}
      {recurringAllowed && showSchedule && client ? <ExperimentScheduleForm definition={currentDefinition} destination={destination} disabled={disabled}
        onClose={() => setShowSchedule(false)}
        onSave={async (request) => {
          const scope = generation.current;
          if (!recurringAllowed || disabled) throw new Error("The selected host is unavailable.");
          const result = await client.scheduleCreate({ ...request, requestId: randomUUID() });
          const target = result.schedule?.target;
          if (result.error || target?.type !== "experiment" || target.experimentId !== currentDefinition.id ||
              target.workspaceId !== destination.workspaceId || target.targetHostId !== destination.serverId) {
            throw new Error(result.error ?? "The host did not confirm this experiment schedule.");
          }
          void queryClient.invalidateQueries({ queryKey: schedulesQueryBaseKey });
          if (scope === generation.current) { setShowSchedule(false); setScheduled(true); }
        }} /> : null}
      {scheduled ? <Text accessibilityLiveRegion="polite" style={styles.hint}>Experiment schedule created. Manage it in Schedules.</Text> : null}
      {swarms ? <View style={styles.review}>
        <Text style={styles.hint}>Select a swarm in this workspace.</Text>
        {!swarms.length ? <Text style={styles.hint}>No swarms in this workspace.</Text> : null}
        <View style={styles.controls}>{swarms.map((swarm) => <Button key={swarm.id}
          label={"Attach to " + swarm.title} disabled={disabled} action={() => void act(async (session, current) => {
            const result = await session.addExperimentToSwarm({ experimentId: experimentId, swarmId: swarm.id });
            if (result.experimentId !== experimentId || result.swarmId !== swarm.id || !result.nodeId) {
              throw new Error("The host did not confirm the swarm attachment.");
            }
            if (current()) { setAttached(swarm.title); setSwarms(null); }
          })} />)}
        <Button label="Cancel swarm selection" action={() => setSwarms(null)} /></View>
      </View> : null}
      {attached ? <Text accessibilityLiveRegion="polite" style={styles.hint}>Attached to {attached}.</Text> : null}
      {canCreateMeasurement && createdSwarm ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
        Created {createdSwarm}. Open Swarms and allow this host to use the measurement. Paired run creation is off until an administrator enables it.
      </Text> : null}
      {confirmation && protectedEvaluator ? <View style={styles.review}>
        <Text accessibilityRole="header" style={styles.section}>Confirm {protectedEvaluator} evaluator</Text>
        <Text style={styles.hint}>Run {currentDefinition.evaluator.command} on the committed inputs listed above?</Text>
        <View style={styles.controls}>
          <Button label={`Run ${protectedEvaluator} evaluator`} disabled={disabled || unavailableBun}
            action={() => control(confirmation.action, confirmation.run)} />
          <Button label="Cancel confirmation" action={() => setConfirmation(null)} />
        </View>
      </View> : null}
      <Text accessibilityRole="header" style={styles.section}>Run ledger</Text>
      {snapshot ? <ExperimentHistory snapshot={snapshot} comparison={comparison} /> : null}
    </> : null}
    {progress ? <Text accessibilityLiveRegion="polite" style={styles.hint}>Updating while this run is active.</Text> : null}
    {runs.length ? runs.map((run, index) => {
      const latest = index === 0;
      const selected = comparison?.inspectedRunId === run.id;
      const evidence = latest ? snapshot : selected ? comparison : null;
      const detail = runReview(currentDefinition, run, evidence?.attempts ?? [], evidence?.metrics ?? [], evidence?.artifacts);
      const reason = decisionReasons[run.id] ?? "";
      const review = latest && detail.review ? <View style={styles.review}>
        <Text style={styles.hint}>{currentDefinition.evaluator.targetValue == null ? "Manual review" : detail.keep ? "Target met" : "Target not met"}</Text>
        <Field label="Review reason" value={reason} maxLength={2000} multiline
          change={(value) => setDecisionReasons((reasons) => ({ ...reasons, [run.id]: value }))} />
        <View style={styles.controls}>
          <Button label="Keep result" disabled={disabled || !reason.trim() || !detail.keep} action={() => decide(run, "keep", detail.sweepDigest)} />
          <Button label="Discard result" disabled={disabled || !reason.trim()} action={() => decide(run, "discard")} />
        </View>
      </View> : null;
      return <View key={run.id} style={styles.run}>
        <Text accessibilityLiveRegion="polite" style={styles.runStatus}>{detail.review ? "Review measurement" : run.status.toUpperCase()}</Text>
        <Text style={styles.hint}>Attempts {run.attemptCount} of {currentDefinition.budget.maxAttempts} | {run.spentSeconds}s | Provider cost: ${(run.spentCents / 100).toFixed(2)}</Text>
        <Text style={styles.hint} selectable>Run receipt: {run.id}</Text>
        {reviewTarget && detail.metric ? <Text style={styles.metric}>{detail.metric.name}: {detail.metric.value}</Text> : null}
        {reviewTarget ? review : null}
        {!reviewTarget && isSwarmExperimentRun(run.id) ? <Text style={styles.hint}>Started by a Swarm workflow. Use Swarms to pause, resume, or retry it.</Text> : null}
        <Text style={styles.hint} selectable>Run baseline: {run.baselineCommit}</Text>
        {evidence?.reviewReason ? <Text selectable style={styles.hint}>Review: {evidence.reviewReason}</Text> : null}
        {!latest && snapshot?.metricHistory ? <View style={styles.controls}>
          <Button label={selected ? "Hide earlier result" : "Compare run " + (runs.length - index)}
            disabled={disabled} selected={selected} action={() => {
              if (selected) { setComparison(null); return; }
              void act(async (session, current) => {
                const result = await session.inspectExperimentRun(experimentId, run.id);
                if (result.definition.workspaceId !== destination.workspaceId ||
                    result.definition.targetHostId !== currentDefinition.targetHostId ||
                    result.definition.baselineCommit !== currentDefinition.baselineCommit ||
                    result.runs.find(item => item.id === run.id)?.revision !== run.revision) {
                  throw new Error("The selected run changed. Refresh the ledger to compare it.");
                }
                if (current()) setComparison(result);
              });
            }} />
        </View> : null}
        {!reviewTarget ? <View style={styles.controls}>
          {([["pause", "Pause"], ["resume", "Resume"], ["retry", "Retry run"],
             ["cancel", "Stop"], ["emergencyStop", "Emergency stop"]] as const)
            .filter(([action]) => latest && detail.controls[action])
            .map(([action, label]) => <Button key={action} label={label}
              disabled={disabled || (unavailableBun && (action === "resume" || action === "retry"))}
              danger={action === "cancel" || action === "emergencyStop"} action={() => requestControl(action, run)} />)}
        </View> : null}
        {evidence?.attempts.filter((attempt) => attempt.runId === run.id).map((attempt) => (
          <View key={attempt.id} style={styles.attempt}>
            <Text style={styles.section}>Attempt {attempt.attempt}: {attempt.status}</Text>
            {attempt.candidateRevision ? <Text style={styles.hint} selectable>{currentDefinition.sweep ? "Source" : "Candidate"} commit: {attempt.candidateRevision}</Text> : null}
            {currentDefinition.sweep && attempt.sweepResult ? <SweepReview plan={currentDefinition.sweep}
              result={attempt.sweepResult} metric={currentDefinition.evaluator.metricName} /> : null}
            {attempt.failureReason ? <Text style={styles.error}>{attempt.failureReason}</Text> : null}
            {attempt.decision ? <Text style={styles.hint}>Decision: {attempt.decision}</Text> : null}
            {evidence.metrics.filter((metric) => metric.runId === run.id && metric.attemptId === attempt.id).map((metric) => (
              <Text key={metric.id} style={styles.metric}>{metric.name}: {metric.value} ({metric.evaluatorVersion})</Text>
            ))}
          </View>
        ))}
        {evidence?.artifacts.filter((artifact) => artifact.runId === run.id).map((artifact) => (
          <View key={artifact.id} style={styles.attempt}>
            <Text style={styles.section}>{artifact.title} ({artifact.kind})</Text>
            <Text style={styles.hint} selectable>Digest: {artifact.digest}</Text>
            <Text style={styles.hint} selectable>Provenance: {artifact.provenance}</Text>
          </View>
        ))}
        {!reviewTarget ? review : null}
      </View>;
    }) : <Text style={styles.hint}>No runs yet.</Text>}
  </View>;
}

const styles = StyleSheet.create({
  disabled: { opacity: 0.45 },
  headerCopy: { flex: 1, minWidth: 0, marginRight: 12 },
  field: { marginTop: 12 },
  attempt: { marginTop: 8, padding: 10, borderRadius: 10, backgroundColor: "#202938" },
  review: { marginTop: 10, padding: 12, borderRadius: 10, backgroundColor: "#243142" },
  metric: { marginTop: 6, color: "#ffd27e", fontSize: 13, fontWeight: "700" },
 backdrop: { flex: 1, alignItems: "center", justifyContent: "center", padding: 24, backgroundColor: "rgba(8,12,18,.68)" }, panel: { width: "100%", maxWidth: 760, maxHeight: "94%", borderRadius: 18, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", overflow: "hidden" }, header: { flexDirection: "row", justifyContent: "space-between", padding: 24, borderBottomWidth: 1, borderBottomColor: "#2a323e" }, eyebrow: { color: "#f1b24a", fontSize: 11, fontWeight: "800", letterSpacing: 1.6 }, title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700", marginTop: 5 }, subtitle: { color: "#8f9baa", fontSize: 13, marginTop: 5, maxWidth: 500 }, close: { width: 34, height: 34, alignItems: "center", justifyContent: "center", borderRadius: 17, backgroundColor: "#222a35" }, closeText: { color: "#dce3eb", fontSize: 24 }, content: { padding: 24, gap: 12 }, notice: { color: "#ffd27e", backgroundColor: "#332814", borderRadius: 10, padding: 12 }, error: { color: "#ff9f9f", backgroundColor: "#3a1e24", borderRadius: 10, padding: 12 }, builder: { padding: 16, borderRadius: 14, backgroundColor: "#1e2631" }, section: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" }, input: { marginTop: 10, padding: 11, borderRadius: 9, borderWidth: 1, borderColor: "#465365", color: "#f7f8fa" }, hint: { color: "#8f9baa", fontSize: 12, lineHeight: 17, marginTop: 7 }, primary: { marginTop: 14, paddingVertical: 12, borderRadius: 10, backgroundColor: "#f1b24a", alignItems: "center" }, primaryText: { color: "#231b0e", fontWeight: "800" }, tabs: { gap: 8 }, tab: { paddingHorizontal: 13, paddingVertical: 9, borderRadius: 999, backgroundColor: "#222a35" }, tabSelected: { backgroundColor: "#43321a", borderWidth: 1, borderColor: "#f1b24a" }, tabText: { color: "#d7dee8", fontSize: 12 }, card: { padding: 16, borderRadius: 14, backgroundColor: "#1b222c" }, controls: { flexDirection: "row", flexWrap: "wrap", gap: 7, marginVertical: 14 }, button: { paddingHorizontal: 11, paddingVertical: 8, borderRadius: 8, backgroundColor: "#2a3544" }, danger: { paddingHorizontal: 11, paddingVertical: 8, borderRadius: 8, backgroundColor: "#4a2429" }, buttonText: { color: "#dce3eb", fontSize: 12, fontWeight: "700" }, run: { paddingVertical: 10, borderTopWidth: 1, borderTopColor: "#303946" }, runStatus: { color: "#ffd27e", fontSize: 12, fontWeight: "800" }, empty: { color: "#9ba7b5", paddingVertical: 16 } });
