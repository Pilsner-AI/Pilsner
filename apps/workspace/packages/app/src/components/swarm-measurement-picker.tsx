import type { DaemonClient } from "@getpaseo/client";
import type { HostDirectory, HostSummary } from "@getpaseo/protocol/hosts";
import { PairedSwarmAgentSchema, PairedSwarmMeasurementSchema, type PairedSwarmAgent, type PairedSwarmMeasurement } from "@getpaseo/protocol/swarm";
import { type Ref, useLayoutEffect, useRef, useState } from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";
import { focusReview } from "./swarm-review-focus";

export type MeasurementDestination = { serverId: string; registrationId: string; label: string };
export type PickedMeasurement = MeasurementDestination & PairedSwarmMeasurement & { managed?: true };
export type MeasurementDiscovery = Pick<DaemonClient, "listHosts" | "listSwarmMeasurements"> &
  Partial<Pick<DaemonClient, "listManagedResearchOffers">>;
export type PickedAgent = MeasurementDestination & PairedSwarmAgent;
export type AgentDiscovery = Pick<DaemonClient, "listHosts" | "listSwarmAgents">;

export function scopedAgentDestinations(items: MeasurementDestination[], sourceId: string): MeasurementDestination[] {
  const hosts = new Map<string, number>();
  const registrations = new Map<string, number>();
  for (const { serverId, registrationId } of items) {
    hosts.set(serverId, (hosts.get(serverId) ?? 0) + 1);
    registrations.set(registrationId, (registrations.get(registrationId) ?? 0) + 1);
  }
  return items.filter(({ serverId, registrationId }) => serverId !== sourceId &&
    hosts.get(serverId) === 1 && registrations.get(registrationId) === 1)
    .map(item => ({ ...item, label: item.label.trim() || "Paired host" }));
}

export function measurementDestinations(directory: HostDirectory, sourceId: string): MeasurementDestination[] {
  if (directory.self.serverId !== sourceId) return [];
  const counts = new Map<string, number>();
  const registrations = new Map<string, number>();
  for (const host of directory.hosts) {
    if (host.serverId) counts.set(host.serverId, (counts.get(host.serverId) ?? 0) + 1);
    registrations.set(host.registrationId, (registrations.get(host.registrationId) ?? 0) + 1);
  }
  return directory.hosts.flatMap((host: HostSummary) => {
    const { serverId, registrationId } = host;
    if (!host.enabled || host.status === "disabled" || !serverId || serverId === sourceId || !registrationId ||
        counts.get(serverId) !== 1 || registrations.get(registrationId) !== 1) return [];
    return [{ serverId, registrationId, label: host.label?.trim() || "Paired host" }];
  });
}

export const measurementHostName = (host: Pick<MeasurementDestination, "serverId" | "label">) => `${host.label} (${host.serverId.slice(-8)})`;

type Offer = { workspaceId: string; title: string; binding: string };
type Placement<T> = MeasurementDestination & T;
export type PlacementGroup = {
  mode: "hostPool" | "selectedHosts";
  remainingNodes: number;
  remainingCents: number | null;
  pinnedHosts: string[];
};
const HOST_LIMIT = 16;
type OfferReply<T> = { workspaceId: string; serverId: string; registrationId: string; items: T[] };
function eligible<T extends Offer>(reply: OfferReply<T>, workspaceId: string, host: MeasurementDestination, identify: (item: T) => string) {
  const { items } = reply;
  if (reply.workspaceId !== workspaceId || reply.serverId !== host.serverId || reply.registrationId !== host.registrationId ||
      items.length > 64 || items.some((item) => !item.workspaceId || !/^[a-f0-9]{64}$/.test(item.binding)) ||
      new Set(items.map(identify)).size !== items.length) {
    throw new Error("The paired host or workspace changed. Refresh the host list and choose again.");
  }
  return items;
}

type PickerProps<T extends Offer> = {
  client: Pick<DaemonClient, "listHosts">;
  sourceId: string;
  workspaceId: string;
  disabled: boolean;
  group?: PlacementGroup;
  onChecking?: (checking: boolean) => void;
  onPick: (items: Placement<T>[]) => void;
};

type MeasurementOffer = PairedSwarmMeasurement & { managed?: true };
export function SwarmMeasurementPicker(props: Omit<PickerProps<MeasurementOffer>, "client"> & {
  client: MeasurementDiscovery;
  scoped?: { key: string; read: () => Promise<MeasurementDestination[]> };
}) {
  return <SwarmPlacementPicker {...props}
    load={async (workspaceId, serverId) => {
      const reply = props.scoped
        ? await props.client.listManagedResearchOffers?.(workspaceId, serverId)
        : await props.client.listSwarmMeasurements(workspaceId, serverId);
      if (!reply) throw new Error("The managed Research catalog is unavailable.");
      return { ...reply, items: reply.items.map((item): MeasurementOffer => ({
        ...PairedSwarmMeasurementSchema.parse(item), ...(props.scoped ? { managed: true } : {}),
      })) };
    }}
    identify={(item) => item.experimentId}
    cost={() => 0}
    category={() => "measurement"}
    fingerprint={(item) => JSON.stringify([item.baselineCommit, item.title, item.managed])}
    describe={(item) => `Workspace ${item.workspaceId.slice(-8)} · Baseline ${item.baselineCommit.slice(0, 12)}`}
    details={(item) => `Experiment: ${item.experimentId}\nBaseline: ${item.baselineCommit}`} />;
}

export function SwarmAgentPicker(props: Omit<PickerProps<PairedSwarmAgent>, "client"> & {
  client: AgentDiscovery;
  scoped?: { key: string; read: () => Promise<MeasurementDestination[]> };
}) {
  return <SwarmPlacementPicker {...props} agent
    load={async (workspaceId, serverId) => {
      const reply = await props.client.listSwarmAgents(workspaceId, serverId);
      return { ...reply, items: reply.items.map((item) => PairedSwarmAgentSchema.parse(item)) };
    }}
    identify={(item) => item.swarmId}
    cost={(item) => item.reservedCents}
    category={(item) => item.kind + ":" + item.riskClass}
    fingerprint={(item) => JSON.stringify([item.agentId, item.kind, item.provider, item.riskClass, item.reservedCents, item.title])}
    describe={(item) => props.group
      ? `Workflow ${item.swarmId.slice(-8)} · ${item.kind} · ${item.provider} · ${item.riskClass.toUpperCase()} · ${item.reservedCents}¢ reserved`
      : `Workspace ${item.workspaceId} · Workflow ${item.swarmId} · Agent ${item.agentId} · ${item.provider} · ${item.riskClass.toUpperCase()} · ${item.reservedCents}¢ reserved`}
    details={(item) => `Workflow: ${item.swarmId}\nAgent: ${item.agentId}`} />;
}

function SwarmPlacementPicker<T extends Offer>({ client, sourceId, workspaceId, disabled, onPick, onChecking, agent, group, scoped,
  load, identify, cost, category, fingerprint, describe, details }: PickerProps<T> & {
  agent?: boolean;
  scoped?: { key: string; read: () => Promise<MeasurementDestination[]> };
  load: (workspaceId: string, serverId: string) => Promise<OfferReply<T>>;
  identify: (item: T) => string;
  cost: (item: T) => number;
  category: (item: T) => string;
  fingerprint: (item: T) => string;
  describe: (item: T) => string;
  details: (item: T) => string;
}) {
  const sequence = useRef(0);
  const [open, setOpen] = useState(false);
  const [hosts, setHosts] = useState<MeasurementDestination[]>([]);
  const [host, setHost] = useState<MeasurementDestination | null>(null);
  const [items, setItems] = useState<T[] | null>(null);
  const [selected, setSelected] = useState<Placement<T>[]>([]);
  const [reviewing, setReviewing] = useState(false);
  const [expanded, setExpanded] = useState<string | null>(null);
  const reviewButton = useRef<View>(null);
  const reviewHeading = useRef<View>(null);
  const restoreFocus = useRef(false);
  const [busy, setBusy] = useState(false);
  useLayoutEffect(() => {
    if (!open || !busy) return;
    onChecking?.(true);
    return () => onChecking?.(false);
  }, [open, busy, onChecking]);
  const [error, setError] = useState("");
  const pool = group?.mode === "hostPool";
  useLayoutEffect(() => {
    if (reviewing) focusReview(reviewHeading.current);
    else if (restoreFocus.current) {
      restoreFocus.current = false;
      focusReview(reviewButton.current);
    }
  }, [reviewing]);
  const groupKey = JSON.stringify(group);
  const loadCount = (item: Placement<T>) => group?.pinnedHosts.filter((id) => id === item.serverId).length ?? 0;
  const overBudget = (item: Placement<T>) => group?.remainingCents != null && cost(item) > group.remainingCents;
  const ranked = pool ? [...selected].sort((a, b) =>
    Number(overBudget(a)) - Number(overBudget(b)) || loadCount(a) - loadCount(b) ||
    cost(a) - cost(b) || (a.serverId < b.serverId ? -1 : a.serverId > b.serverId ? 1 : 0)) : selected;
  const plan = pool ? ranked.slice(0, 1) : ranked;
  const total = plan.reduce((sum, item) => sum + cost(item), 0);
  const problem = !group ? "" :
    plan.length > group.remainingNodes ? "Remove a step or select fewer hosts to fit the child limit." :
    group.remainingCents === null ? "Check the workflow budget and provider estimates first." :
    total > group.remainingCents ? "These steps exceed the remaining provider budget." :
    pool && selected.some((item) => category(item) !== category(selected[0])) ?
      "Pool offers must have the same step type and risk level." : "";

  useLayoutEffect(() => {
    setOpen(false);
    setSelected([]);
    setReviewing(false);
    setHosts([]);
    setHost(null);
    setItems(null);
    setBusy(false);
    setError("");
    return () => { sequence.current += 1; };
  }, [client, sourceId, workspaceId, disabled, group?.mode, scoped?.key]);

  // A budget or draft change invalidates confirmation, not the operator's choices.
  useLayoutEffect(() => {
    setReviewing(false);
    setExpanded(null);
    setBusy(false);
    return () => { sequence.current += 1; };
  }, [groupKey]);

  const readHosts = async () => {
    if (scoped) return scoped.read();
    const directory = await client.listHosts();
    if (directory.self.serverId !== sourceId) throw new Error("The source host changed.");
    return measurementDestinations(directory, sourceId);
  };

  const loadHosts = async () => {
    const token = ++sequence.current;
    setOpen(true);
    setSelected([]);
    setReviewing(false);
    setHosts([]);
    setHost(null);
    setItems(null);
    setError("");
    setBusy(true);
    try {
      const destinations = await readHosts();
      if (token === sequence.current) setHosts(destinations.slice(0, 64));
    } catch {
      if (token === sequence.current) setError("Could not load paired hosts for this source. Refresh and try again.");
    } finally {
      if (token === sequence.current) setBusy(false);
    }
  };

  const chooseHost = async (next: MeasurementDestination) => {
    const token = ++sequence.current;
    setHost(next);
    setItems(null);
    setError("");
    setBusy(true);
    try {
      const reply = await load(workspaceId, next.serverId);
      if (token === sequence.current) setItems(eligible(reply, workspaceId, next, identify));
    } catch {
      if (token === sequence.current) setError(agent ? "Could not load agent offers. Check the pairing, host support and workspace access."
        : "Could not load eligible measurements. Check the pairing and workspace access, then try again.");
    } finally {
      if (token === sequence.current) setBusy(false);
    }
  };

  const confirm = async (choices: Placement<T>[]) => {
    if (!choices.length || busy || disabled || problem) return;
    const token = ++sequence.current;
    setItems(null);
    setError("");
    setBusy(true);
    try {
      const directory = await readHosts();
      if (token !== sequence.current) return;
      const checked: Placement<T>[] = [];
      for (const choice of choices) {
        const match = directory.find((entry) => entry.serverId === choice.serverId &&
          entry.registrationId === choice.registrationId && entry.label === choice.label);
        if (!match) throw new Error("Registration changed");
        const reply = await load(workspaceId, match.serverId);
        if (token !== sequence.current) return;
        const current = eligible(reply, workspaceId, match, identify).find((item) =>
          item.workspaceId === choice.workspaceId && identify(item) === identify(choice) &&
          item.binding === choice.binding && fingerprint(item) === fingerprint(choice));
        if (!current) throw new Error("Offer changed");
        checked.push({ ...current, ...match });
      }
      // Changes to an alternative can change the recommendation. Check the whole
      // reviewed set, but only pin the offered winner in a pool.
      onPick(pool ? checked.slice(0, 1) : checked);
      setOpen(false);
    } catch {
      if (token !== sequence.current) return;
      setReviewing(false);
      setSelected([]);
      setError(agent ? "The agent offer or pairing changed. Refresh and choose again."
        : "The measurement or pairing is no longer available. Refresh and choose again.");
    } finally {
      if (token === sequence.current) setBusy(false);
    }
  };

  const chooseOffer = (item: T) => {
    if (!host || busy || disabled) return;
    const choice = { ...item, ...host };
    if (!group) return void confirm([choice]);
    const rest = selected.filter((entry) => entry.serverId !== host.serverId);
    if (rest.length >= HOST_LIMIT) {
      setError("Choose at most 16 hosts per group.");
      return;
    }
    setError("");
    setSelected([...rest, choice]);
  };
  const title = group ? agent ? "Choose agent workflows" : "Choose measurements"
    : agent ? "Add paired agent node" : "Add paired measurement node";
  if (!open) return <SwarmButton title={title} disabled={disabled} onPress={() => void loadHosts()} />;
  return <View style={styles.box}>
    <Text accessibilityRole="header" style={styles.heading}>{agent ? "Paired agent workflow" : "Paired Rust measurement"}</Text>
    <Text style={styles.hint}>{agent ? "Choose a workflow offered by the destination owner. They must dispatch it there. Work instructions and output stay on that host."
      : "Choose an Interact host where this device can edit the destination workspace."}</Text>
    <View style={styles.row}>
      {!reviewing ? <SwarmButton title="Refresh paired hosts" disabled={disabled} onPress={() => void loadHosts()} /> : null}
      <SwarmButton title={agent ? "Close agent picker" : "Close measurement picker"} onPress={() => { sequence.current += 1; setOpen(false); }} />
    </View>
    {!reviewing ? <View style={styles.row}>{hosts.map((entry) => <SwarmButton key={entry.registrationId} title={measurementHostName(entry)}
      label={`Choose paired host ${hosts.some(other => other !== entry && other.label === entry.label) ? measurementHostName(entry) : entry.label}`} pressed={entry.registrationId === host?.registrationId}
      disabled={disabled} onPress={() => void chooseHost(entry)} />)}</View> : null}
    {busy ? <Text role="status" style={styles.hint}>Checking paired host...</Text> : null}
    {error ? <Text accessibilityRole="alert" style={styles.hint}>{error}</Text> : null}
    {!busy && !error && hosts.length === 0 ? <Text style={styles.hint}>No enabled paired hosts are available.</Text> : null}
    {items?.length === 0 ? <Text style={styles.hint}>{agent ? "No agent workflows are offered by this host." : "No eligible Rust measurements are available on this host."}</Text> : null}
    {host && !reviewing && items?.map((item) => <View key={identify(item)} style={styles.row}>
      <SwarmButton title={`${group ? "Select" : "Add"} ${item.title}`}
        label={`${group ? "Select" : "Add"} ${item.title} from ${host.label}`}
        pressed={group ? selected.some(entry => entry.serverId === host.serverId && identify(entry) === identify(item)) : undefined}
        disabled={disabled || busy} onPress={() => chooseOffer(item)} />
      <Text style={styles.hint}>{describe(item)}</Text>
    </View>)}
    {group ? <>
      <Text style={styles.hint}>{pool
        ? "Choose at least two alternatives. Within budget, prefer fewer steps in this draft, then lower cost. Confirm one fixed destination."
        : "Choose one offer per host. Each becomes an independent step. Adding steps does not start work."}</Text>
      {ranked.map((choice) => <View key={choice.serverId} style={[styles.choice, reviewing && pool && choice === plan[0] && styles.recommended]}>
        <Text style={styles.heading}>{measurementHostName(choice)} · {choice.title}</Text>
        <Text selectable style={styles.hint}>{describe(choice)}</Text>
        {pool ? <Text style={styles.hint}>
          {overBudget(choice) ? "Over budget" : "Assigned in this draft: " + loadCount(choice)}
          {reviewing && choice !== plan[0] ? " · Alternative only" : ""}
        </Text> : null}
        {reviewing ? <>
          <SwarmButton title={expanded === choice.serverId ? "Hide identifiers" : "Show identifiers"}
            label={`Identifiers for ${measurementHostName(choice)}`} expanded={expanded === choice.serverId}
            onPress={() => setExpanded(expanded === choice.serverId ? null : choice.serverId)} />
          {expanded === choice.serverId ? <Text selectable style={styles.hint}>
            {`Host: ${choice.serverId}\nRegistration: ${choice.registrationId}\nWorkspace: ${choice.workspaceId}\n${details(choice)}`}
          </Text> : null}
        </> : <SwarmButton title="Remove" label={`Remove ${choice.title} from ${measurementHostName(choice)}`}
          disabled={busy} onPress={() => setSelected(selected.filter(item => item !== choice))} />}
      </View>)}
      {problem ? <Text accessibilityRole="alert" style={styles.hint}>{problem}</Text> : null}
      {reviewing ? <>
        <View ref={reviewHeading} accessible accessibilityRole="header" tabIndex={-1}>
        <Text style={styles.heading}>
          {pool ? "Recommended: " + measurementHostName(plan[0]) : "Review destinations"} · {total}¢ reserved
        </Text>
        </View>
        <Text style={styles.hint}>No automatic failover. Each host and offer is checked again before adding work.</Text>
        <View style={styles.row}>
          <SwarmButton title="Edit choices" disabled={busy} onPress={() => {
            restoreFocus.current = true;
            setReviewing(false);
          }} />
          <SwarmButton title={pool ? "Add recommended step" : `Add ${plan.length} pinned ${plan.length === 1 ? "step" : "steps"}`}
            disabled={busy || !!problem} onPress={() => void confirm(ranked)} />
        </View>
      </> : <SwarmButton buttonRef={reviewButton} title={pool ? "Review host pool" : "Review selected hosts"}
        disabled={busy || !!problem || selected.length < (pool ? 2 : 1)} onPress={() => setReviewing(true)} />}
    </> : null}
  </View>;
}

const styles = StyleSheet.create({
  choice: { padding: 10, borderRadius: 8, backgroundColor: "#202938", gap: 6, borderLeftWidth: 3, borderColor: "#465365" },
  recommended: { borderColor: "#f1b24a", backgroundColor: "#332814" },
  box: { padding: 10, borderWidth: 1, borderColor: "#465365", borderRadius: 8, gap: 6 },
  row: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 },
  heading: { color: "#f7f8fa", fontWeight: "700", fontSize: 13 },
  hint: { color: "#abb8c8", fontSize: 12, lineHeight: 17 },
  button: { padding: 8, alignSelf: "flex-start", maxWidth: "100%", minHeight: 40, justifyContent: "center", borderWidth: 1, borderRadius: 8, borderColor: "transparent", backgroundColor: "#2a3544" },
  picked: { borderColor: "#f1b24a", backgroundColor: "#43321a" },
  disabled: { opacity: 0.45 },
  buttonText: { color: "#f0f4f9", fontSize: 12, fontWeight: "600" },
});

function SwarmButton({ title, label, pressed, expanded, disabled, onPress, buttonRef }: {
  buttonRef?: Ref<View>;
  title: string; label?: string; pressed?: boolean; expanded?: boolean; disabled?: boolean; onPress: () => void;
}) {
  return <Pressable ref={buttonRef} accessibilityRole="button" accessibilityLabel={label ?? title} aria-pressed={pressed}
    accessibilityState={{ disabled, expanded }} aria-expanded={expanded} disabled={disabled} onPress={onPress}
    style={[styles.button, pressed && styles.picked, disabled && styles.disabled]}>
    <Text style={styles.buttonText}>{title}</Text>
  </Pressable>;
}
