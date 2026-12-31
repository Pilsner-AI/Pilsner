// Pilsner's shared visual swarm editor.
import type { HubSwarmMeasurementTransfer, SwarmArtifactKind, SwarmDefinition, SwarmNode, SwarmNodeKind } from "@getpaseo/protocol/swarm";
import { randomUUID } from "expo-crypto";
import { Fragment, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";

import { SwarmDragHandle, SwarmDropZone, swarmPointerDrag } from "./swarm-dag-drag";
import { canAddPrerequisite, moveSwarmNode, normalizeSwarmArtifactKinds, parseSwarmBudget, removeSwarmNode, SWARM_PARALLEL_LIMIT, swarmNodeColumns } from "./swarm-dag-model";
import { measurementHostName, SwarmAgentPicker, SwarmMeasurementPicker, type AgentDiscovery, type MeasurementDiscovery, type MeasurementDestination, type PickedAgent, type PickedMeasurement, type PlacementGroup } from "./swarm-measurement-picker";
import { HubMeasurementPicker, hubTargetError, useHubMeasurementExpiry, type HubMeasurementHost, type PairedHubSource, type ReviewedPairedHub } from "./swarm-hub-measurement";
import { CheckboxRow } from "./ui/checkbox";

const templates: SwarmNodeKind[] = ["analysis", "coding", "testing", "review", "git", "terminal", "browser", "provider", "evaluation", "approval", "artifact"];
const topologies: [SwarmNode["topology"], string][] = [
  ["local", "local"], ["hostPool", "host pool"], ["selectedHosts", "selected hosts"],
  ["hub", "hub"], ["pairedHosts", "paired hosts"], ["remote", "remote"],
];
const colors: Record<SwarmNodeKind, string> = {
  analysis: "#6ea8fe", coding: "#f1b24a", testing: "#62d69a", review: "#c59bff", git: "#ff9f9f",
  terminal: "#9ba7b5", browser: "#7dd3fc", provider: "#fca5a5", evaluation: "#a7f3d0", approval: "#fde68a",
  artifact: "#d7dee8", experiment: "#f1b24a",
};

const defaultBudget = { wallClockSeconds: 7200, providerBudgetCents: 5000, maxParallel: 16, maxChildren: 64, maxDepth: 16 };
const localOfferNodeId = "paired-agent-offer";
const numberOfBytes = (value: string) => new TextEncoder().encode(value).length;
const nodeTitle = (node: SwarmNode) => node.title.trim() || node.kind;
const nodeLabel = (node: SwarmNode, index: number) => `${index + 1}. ${nodeTitle(node)}`;

function defaultNodes(): SwarmNode[] {
  return [
    { id: "analyze", title: "Analyze task", kind: "analysis", dependsOn: [], riskClass: "r0", maxAttempts: 3, requiredArtifacts: ["summary"], topology: "local" },
    { id: "implement", title: "Implement changes", kind: "coding", dependsOn: ["analyze"], riskClass: "r1", maxAttempts: 3, requiredArtifacts: ["diff"], topology: "local" },
    { id: "verify", title: "Run verification", kind: "testing", dependsOn: ["implement"], riskClass: "r1", maxAttempts: 3, requiredArtifacts: ["test"], topology: "local" },
  ];
}

export function SwarmGraph({ nodes }: { nodes: SwarmNode[] }) {
  const labels = new Map(nodes.map((node, index) => [node.id, nodeLabel(node, index)]));
  return (
    <ScrollView horizontal contentContainerStyle={styles.graph}>
      {swarmNodeColumns(nodes).map((column, index) => (
        <View key={index} style={styles.column}>
          <Text style={styles.label}>Stage {index + 1}</Text>
          {column.map((node) => (
            <View key={node.id} style={[styles.card, { borderLeftColor: colors[node.kind] }]}>
              <Text style={styles.cardTitle}>{labels.get(node.id)}</Text>
              <Text style={styles.hint}>{node.kind} · {node.riskClass.toUpperCase()}</Text>
              {node.hubMeasurement ? <Text style={styles.hint}>Hub Research measurement · {node.hubMeasurement.trigger}</Text> : null}
              {node.pairedMeasurement && node.hostId ? <Text style={styles.hint}>Paired measurement · Host {node.hostId.slice(-8)}</Text> : null}
              {node.pairedAgent && node.hostId ? <Text style={styles.hint}>Paired agent · Host {node.hostId.slice(-8)} · {node.provider} · {node.reservedCents}¢ reserved</Text> : null}
              <Text style={styles.hint}>
                {node.dependsOn.length ? `After ${node.dependsOn.map((id) => labels.get(id) ?? id).join(", ")}` : "No prerequisites"}
              </Text>
            </View>
          ))}
        </View>
      ))}
    </ScrollView>
  );
}

export type SwarmAgentOption = { id: string; title: string; provider: string };
export const swarmArtifactKinds: SwarmArtifactKind[] = ["summary", "diff", "test", "log", "trace", "evidence"];
const artifactLabel = (kind: string) => kind === "test" ? "Test report" : kind;
export const canAssign = (node: SwarmNode) => !node.hubMeasurement && !node.pairedMeasurement && !node.pairedAgent && node.topology === "local" && ["analysis", "coding", "testing", "review", "provider", "evaluation"].includes(node.kind);

type EditorProps = {
  canOfferAgent?: boolean;
  agents?: SwarmAgentOption[];
  workspaceId: string;
  source: SwarmDefinition | null;
  connected: boolean;
  saving: boolean;
  onSave: (definition: SwarmDefinition) => Promise<void>;
  onCancelCopy: () => void;
  onDraftChange?: (dirty: boolean) => void;
  measurementSource?: { client: MeasurementDiscovery; serverId: string; hosts: MeasurementDestination[];
    readScopedHosts?: () => Promise<MeasurementDestination[]> };
  hubMeasurementHost?: HubMeasurementHost;
  pairedHubSource?: PairedHubSource;
  pairedHubHost?: HubMeasurementHost;
  hubSelectionKey?: string;
  agentSource?: { client: AgentDiscovery; serverId: string; hosts: MeasurementDestination[];
    readScopedHosts?: () => Promise<MeasurementDestination[]> };
};

export function SwarmDagEditor({ workspaceId, source, connected, saving, onSave, onCancelCopy, onDraftChange, agents = [], measurementSource, agentSource, canOfferAgent = !!agentSource, hubMeasurementHost, pairedHubSource, pairedHubHost, hubSelectionKey }: EditorProps) {
  const baseBudget = source?.budget ?? defaultBudget;
  const [title, setTitle] = useState(source ? `${source.title.slice(0, 250)} copy` : "New development swarm");
  const [minutes, setMinutes] = useState(String(baseBudget.wallClockSeconds / 60));
  const [dollars, setDollars] = useState(String(baseBudget.providerBudgetCents / 100));
  const [parallel, setParallel] = useState(String(Math.min(baseBudget.maxParallel, SWARM_PARALLEL_LIMIT)));
  const [nodes, setNodes] = useState(() => (source?.nodes ?? defaultNodes()).map((node) => ({ ...node, requiredArtifacts: normalizeSwarmArtifactKinds(node.requiredArtifacts) })));
  const hubPickerHost = hubMeasurementHost ?? pairedHubHost;
  const hubNode = nodes.find(node => node.hubMeasurement);
  const copiedOffer = source?.nodes.find(node => node.id === hubNode?.id)?.hubMeasurement;
  const hubReview = useRef<{ client: PairedHubSource; proof: ReviewedPairedHub } | null>(null);
  const hubExpired = useHubMeasurementExpiry(hubNode?.hubMeasurement?.expiresMs);
  const replaceOffer = !!hubNode?.hubMeasurement && (hubNode.hubMeasurement.runId === copiedOffer?.runId || hubExpired);
  const hubProblem = hubNode?.hubMeasurement
    ? hubNode.pairedMeasurement
      ? (!replaceOffer && (hubReview.current?.client !== pairedHubSource || !hubReview.current?.proof.current())
        ? "The paired Hub connection changed. Remove and review the transfer again." : null)
      : hubTargetError({ ...hubNode.hubMeasurement, hostId: hubNode.hostId }, workspaceId, hubMeasurementHost)
    : null;
  const [topology, setTopology] = useState<SwarmNode["topology"]>("local");
  const [autoApproveThrough, setAutoApproveThrough] = useState(source?.autoApproveThrough ?? 2);
  const [evaluatorRequired, setEvaluatorRequired] = useState(source?.evaluatorRequired ?? true);
  const [settingsNode, setSettingsNode] = useState<string | null>(null);
  const [reservations, setReservations] = useState<Record<string, string>>({});
  const draftState = JSON.stringify([title, minutes, dollars, parallel, nodes, autoApproveThrough, evaluatorRequired, reservations]);
  const initialDraft = useRef(draftState);
  const dirty = !!source || draftState !== initialDraft.current;
  useLayoutEffect(() => { onDraftChange?.(dirty); }, [dirty, onDraftChange]);
  const [openPrerequisites, setOpenPrerequisites] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [showPreview, setShowPreview] = useState(false);
  const [checkingAgent, setCheckingAgent] = useState(false);
  const [checkingMeasurement, setCheckingMeasurement] = useState(false);
  const checkingPlacement = checkingAgent || checkingMeasurement;
  const saveDisabled = !connected || saving || replaceOffer || checkingPlacement;
  const swarmName = useRef<TextInput>(null);
  const nodeNames = useRef(new Map<string, TextInput>());
  const focusAfterRemove = useRef<string | null | undefined>(undefined);
  const draftId = useRef<string | null>(null);
  const groupedAgents = useRef(new Set<string>());
  const isLocalOfferTemplate = nodes.length === 1 && nodes[0].id === localOfferNodeId;
  const canUseLocalOfferTemplate = canOfferAgent && !source && !isLocalOfferTemplate &&
    (nodes.length === 0 || (Object.keys(reservations).length === 0 && JSON.stringify(nodes) === JSON.stringify(defaultNodes())));

  useEffect(() => {
    const id = focusAfterRemove.current;
    if (id === undefined) return;
    focusAfterRemove.current = undefined;
    if (id === null) swarmName.current?.focus();
    else nodeNames.current.get(id)?.focus();
  }, [nodes]);

  useEffect(() => {
    if (source) swarmName.current?.focus();
  }, [source]);

  const updateNode = (id: string, update: (node: SwarmNode) => SwarmNode) => {
    setNodes((current) => current.map((node) => node.id === id ? update(node) : node));
  };

  const addNode = (kind: SwarmNodeKind) => {
    if (saving || topology !== "local" || nodes.length >= baseBudget.maxChildren) return;
    const node: SwarmNode = {
      id: `node_${randomUUID()}`, title: kind[0].toUpperCase() + kind.slice(1), kind,
      dependsOn: [], riskClass: kind === "approval" ? "r3" : "r1", maxAttempts: 3, requiredArtifacts: [], topology,
    };
    setNodes((current) => current.length < baseBudget.maxChildren ? [...current, node] : current);
    setNotice(`Added ${node.title} with no prerequisites.`);
  };

  const groupMode = topology === "selectedHosts" || topology === "hostPool" ? topology : undefined;
  const remainingBudget = () => {
    try {
      const budget = parseSwarmBudget(baseBudget, minutes, dollars, parallel);
      let remaining = budget.providerBudgetCents;
      for (const node of nodes) {
        if (!node.agentId) continue;
        const value = reservations[node.id] ?? String(node.reservedCents ?? "");
        if (!/^\d+$/.test(value) || !Number.isSafeInteger(Number(value))) return null;
        remaining -= Number(value);
      }
      return remaining;
    } catch {
      return null;
    }
  };
  const group: PlacementGroup | undefined = groupMode ? {
    mode: groupMode, remainingNodes: baseBudget.maxChildren - nodes.length,
    remainingCents: remainingBudget(), pinnedHosts: nodes.flatMap(node => node.hostId ? [node.hostId] : []),
  } : undefined;

  // Placement is resolved in the draft. The scheduler only receives exact, reviewed pins.
  const addPlacements = (items: (PickedMeasurement | PickedAgent)[]) => {
    if (!connected || saving || !items.length || nodes.length + items.length > baseBudget.maxChildren) return;
    const additions = items.map((item): SwarmNode => {
      const common = {
        id: `node_${randomUUID()}`, title: item.title, topology: "pairedHosts" as const,
        dependsOn: [], maxAttempts: 1, requiredArtifacts: [], hostId: item.serverId,
      };
      const pin = { workspaceId: item.workspaceId, registrationId: item.registrationId, binding: item.binding };
      if ("experimentId" in item) return {
        ...common, kind: "experiment", riskClass: "r2", reservedCents: 0,
        experimentId: item.experimentId, pairedMeasurement: { ...pin, ...(item.managed ? { managed: true } : {}) },
      };
      return {
        ...common, kind: item.kind, riskClass: item.riskClass, reservedCents: item.reservedCents,
        agentId: item.agentId, provider: item.provider, pairedAgent: { ...pin, swarmId: item.swarmId },
      };
    });
    if (group) for (const node of additions) {
      if (node.pairedAgent) groupedAgents.current.add(node.id);
    }
    setNodes(current => current.length + additions.length <= baseBudget.maxChildren ? [...current, ...additions] : current);
    setNotice(items.length === 1
      ? `Added ${items[0].title}, pinned to ${measurementHostName(items[0])}, with no prerequisites.`
      : `Added ${items.length} pinned steps with no prerequisites.`);
  };

  const addHubMeasurement = ({ experimentId, hostId, ...pin }: HubSwarmMeasurementTransfer, paired?: ReviewedPairedHub) => {
    const pairedProblem = !pairedHubSource || !paired?.current() || paired.receipt.workspaceId !== workspaceId ||
      paired.receipt.hostId !== hostId || pin.expiresMs <= Date.now();
    const pairedMeasurement = paired && {
      workspaceId: pin.workspaceId, registrationId: paired.receipt.registrationId, binding: paired.receipt.binding,
      ...(paired.receipt.managed ? { managed: true as const } : {}),
    };
    if (!connected || saving || (hubNode ? !replaceOffer : nodes.length >= baseBudget.maxChildren) ||
      (paired ? pairedProblem : hubTargetError({ ...pin, hostId }, workspaceId, hubMeasurementHost))) return;
    if (hubNode) {
      if (pin.runId === copiedOffer?.runId || pin.runId === hubNode.hubMeasurement?.runId) {
        setError("Request a new transfer from Hub Research. The previous transfer cannot be reused.");
        return;
      }
      hubReview.current = paired && pairedHubSource ? { client: pairedHubSource, proof: paired } : null;
      focusAfterRemove.current = hubNode.id;
      updateNode(hubNode.id, previous => ({
        ...previous, title: `Hub measurement: ${pin.trigger}`, experimentId, hostId, hubMeasurement: pin, pairedMeasurement,
      }));
      setError("");
      setNotice("Replaced the Hub transfer. Dependencies and review settings are unchanged.");
      return;
    }
    const node: SwarmNode = {
      id: `node_${randomUUID()}`, title: `Hub measurement: ${pin.trigger}`, kind: "experiment",
      dependsOn: [], riskClass: "r2", maxAttempts: 1, requiredArtifacts: [], topology: "hub",
      hostId, experimentId, hubMeasurement: pin, ...(pairedMeasurement ? { pairedMeasurement } : {}),
    };
    hubReview.current = paired && pairedHubSource ? { client: pairedHubSource, proof: paired } : null;
    focusAfterRemove.current = node.id;
    setNodes(current => current.length < baseBudget.maxChildren && !current.some(item => item.hubMeasurement)
      ? [...current, node] : current);
    setNotice(paired ? "Added the pinned Hub Research measurement. Allow both hosts under Policy guardrails after saving." :
      "Added the pinned Hub Research measurement. Allow its local host under Policy guardrails after saving.");
  };

  const useLocalOfferTemplate = () => {
    if (!connected || saving || !canUseLocalOfferTemplate) return;
    setNodes([{ id: localOfferNodeId, title: "Review", kind: "review", topology: "local", riskClass: "r2",
      maxAttempts: 1, dependsOn: [], requiredArtifacts: [] }]);
    setSettingsNode(localOfferNodeId);
    focusAfterRemove.current = localOfferNodeId;
    setNotice("Local agent offer template is ready for assignment.");
  };

  const moveNode = (id: string, beforeId: string | null) => {
    if (saving) return;
    const next = moveSwarmNode(nodes, id, beforeId);
    if (next === nodes) return;
    setNodes(next);
    const index = next.findIndex((node) => node.id === id);
    setNotice(`${nodeTitle(next[index])} moved to position ${index + 1}.`);
  };

  const setPrerequisite = (target: SwarmNode, prerequisite: SwarmNode, enabled: boolean) => {
    if (saving) return;
    if (enabled && !canAddPrerequisite(nodes, target.id, prerequisite.id)) {
      if (!target.dependsOn.includes(prerequisite.id)) setNotice("That dependency would create a cycle.");
      return;
    }
    setNodes((current) => {
      if (enabled && !canAddPrerequisite(current, target.id, prerequisite.id)) return current;
      return current.map((node) => node.id !== target.id ? node : {
        ...node, dependsOn: enabled
          ? [...node.dependsOn, prerequisite.id]
          : node.dependsOn.filter((id) => id !== prerequisite.id),
      });
    });
    setNotice(`${enabled ? "Added" : "Removed"} ${nodeTitle(prerequisite)} as a prerequisite for ${nodeTitle(target)}.`);
  };

  const save = async () => {
    if (saveDisabled) return;
    setError("");
    try {
      const cleanTitle = title.trim();
      if (!cleanTitle || numberOfBytes(cleanTitle) > 256) throw new Error("Enter a swarm name of at most 256 bytes.");
      if (!nodes.length) throw new Error("Add at least one node.");
      if (replaceOffer) throw new Error("Replace the previous Hub transfer before saving this workflow.");
      if (nodes.some((node) => !node.title.trim())) throw new Error("Enter a name for every node.");
      const pin = hubNode?.hubMeasurement;
      const problem = pin && (pin.expiresMs <= Date.now()
        ? "This transfer expired. Get a fresh transfer from Hub Research."
        : hubNode.pairedMeasurement
          ? hubReview.current?.client !== pairedHubSource || !hubReview.current?.proof.current()
            ? "The paired Hub connection changed. Remove and review the transfer again." : null
          : hubTargetError({ ...pin, hostId: hubNode.hostId }, workspaceId, hubMeasurementHost));
      if (problem) throw new Error(problem);
      const budget = parseSwarmBudget(baseBudget, minutes, dollars, parallel);
      const preparedNodes = nodes.map((node) => {
        if (node.pairedAgent) {
          if (!agentSource) throw new Error("Open this swarm on its source host to save paired agent work.");
          if (agentSource.readScopedHosts && !agentSource.hosts.some(host => host.serverId === node.hostId &&
              host.registrationId === node.pairedAgent?.registrationId)) {
            throw new Error("A pinned agent host is no longer available for this workspace.");
          }
          if ((node.reservedCents ?? 0) > budget.providerBudgetCents) throw new Error(`Increase the provider budget to cover ${nodeTitle(node)}.`);
          return node;
        }
        if (!node.agentId || !canAssign(node)) return { ...node, title: node.title.trim() };
        const prompt = node.prompt?.trim();
        const estimate = reservations[node.id] ?? String(node.reservedCents ?? "");
        if (!prompt || numberOfBytes(prompt) > 8192) throw new Error(`Enter work instructions for ${nodeTitle(node)} (up to 8,192 bytes).`);
        const reservedCents = Number(estimate);
        if (!/^\d+$/.test(estimate) || reservedCents > budget.providerBudgetCents || (node.provider !== "mock" && reservedCents === 0)) {
          throw new Error(`Enter a provider estimate in whole cents for ${nodeTitle(node)} within the swarm budget. Only mock agents accept zero.`);
        }
        return { ...node, title: node.title.trim(), prompt, reservedCents };
      });
      if (preparedNodes.some(node => groupedAgents.current.has(node.id)) &&
          preparedNodes.reduce((sum, node) => sum + (node.reservedCents ?? 0), 0) > budget.providerBudgetCents) {
        throw new Error("The combined step estimates exceed the workflow budget. Adjust the budget or remove a step.");
      }
      const now = new Date().toISOString();
      await onSave({
        id: draftId.current ??= `swarm_${randomUUID()}`,
        workspaceId, ownerId: "local-owner", title: cleanTitle, budget, autoApproveThrough,
        nodes: preparedNodes,
        evaluatorRequired, createdAt: now, updatedAt: now,
      });
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not save the swarm.");
    }
  };

  return (
    <View style={styles.editor}>
      <Text accessibilityRole="header" style={styles.heading}>{source ? "Edit a swarm copy" : "Create a swarm"}</Text>
      {source ? <Text style={styles.hint}>Editing a copy of {source.title}. The new swarm starts with default guardrails and no run history.</Text> : null}
      <Text style={styles.label}>Swarm name</Text>
      <TextInput ref={swarmName} value={title} onChangeText={setTitle} editable={!saving} maxLength={256} style={styles.input} accessibilityLabel="Swarm name" />
      <View style={styles.row}>
        <View style={styles.budgetField}>
          <Text style={styles.label}>Minutes</Text>
          <TextInput value={minutes} onChangeText={setMinutes} editable={!saving} keyboardType="decimal-pad" style={styles.input} accessibilityLabel="Wall clock budget" />
        </View>
        <View style={styles.budgetField}>
          <Text style={styles.label}>Provider $</Text>
          <TextInput value={dollars} onChangeText={setDollars} editable={!saving} keyboardType="decimal-pad" style={styles.input} accessibilityLabel="Provider budget" />
        </View>
        <View style={styles.budgetField}>
          <Text style={styles.label}>Parallel (1–{SWARM_PARALLEL_LIMIT})</Text>
          <TextInput value={parallel} onChangeText={setParallel} editable={!saving} keyboardType="number-pad" style={styles.input} accessibilityLabel="Parallel child limit" />
        </View>
      </View>
      <CheckboxRow accessibilityLabel="Require a workflow evaluation" checked={evaluatorRequired}
        disabled={saving} onToggle={() => setEvaluatorRequired(value => !value)}
        style={[styles.action, styles.checkbox, evaluatorRequired && styles.selected]}>
        <Text style={styles.actionText}>Require a workflow evaluation</Text>
      </CheckboxRow>
      <Text style={styles.hint}>{evaluatorRequired
        ? "Review each step here before the next one starts. Paired measurements also need Keep on the destination."
        : "Paired measurements still need Keep on the destination. Required artifacts and manual handoffs still need review."}</Text>
      <Text style={styles.label}>Automatic approval through</Text>
      <View style={styles.row}>
        {Array.from({ length: source?.autoApproveThrough === 3 ? 4 : 3 }, (_, level) => (
          <Action key={level} title={`R${level}`} label={`Automatic approval through R${level}`} selected={autoApproveThrough === level} disabled={saving} onPress={() => setAutoApproveThrough(level)} />
        ))}
        <Text style={styles.hint}>R3 always pauses for independent approval.</Text>
      </View>
      <Text style={styles.hint}>{autoApproveThrough === 0
        ? "Eligible R1 analysis and review steps can go to their parent agent. Enable parent review in Policy guardrails after saving."
        : "Choose R0 to leave R1 analysis and review steps open for parent approval."}</Text>
      <Text style={styles.label}>Topology for new nodes</Text>
      <View style={styles.row}>
        {topologies.map(([value, label]) => (
          <Action key={value} title={label} label={`New node topology: ${label}`} selected={topology === value}
            disabled={saving || value === "remote" || (value === "hub" ? !hubPickerHost :
              value !== "local" && !measurementSource && !agentSource)} onPress={() => setTopology(value)} />
        ))}
      </View>
      {topology === "local" ? <>
      <Text style={styles.label}>Add node template</Text>
      {canUseLocalOfferTemplate ? <Action title="Use local agent offer template" disabled={!connected || saving} onPress={useLocalOfferTemplate} /> : null}
      {isLocalOfferTemplate ? <Text style={styles.hint}>
        Assign one local agent, enter its instructions and provider estimate, and save the workflow. In Policy guardrails, review and enable paired requests when the host confirms this workflow is eligible.
      </Text> : null}
      <View style={styles.row}>
        {templates.map((kind) => (
          <Action key={kind} title={`+ ${kind}`} label={`Add ${kind} node`} disabled={saving || nodes.length >= baseBudget.maxChildren} onPress={() => addNode(kind)} />
        ))}
      </View>
      </> : <Text style={styles.hint}>
        {topology === "hub" ? (pairedHubSource ? "Pin an approved Hub Research transfer to the host it names." : "Pin an approved Hub Research transfer to this local host.") : groupMode === "hostPool" ? "Review alternatives and pin one offer before saving." :
          groupMode === "selectedHosts" ? "Add independent steps on the machines you choose." :
            "Pin a measurement or an agent workflow to one paired machine."}
      </Text>}
      {measurementSource ? <SwarmMeasurementPicker client={measurementSource.client} sourceId={measurementSource.serverId} workspaceId={workspaceId}
        scoped={measurementSource.readScopedHosts ? { key: JSON.stringify(measurementSource.hosts), read: measurementSource.readScopedHosts } : undefined}
        onChecking={setCheckingMeasurement}
        disabled={!connected || saving || nodes.length >= baseBudget.maxChildren} group={group} onPick={addPlacements} /> : null}
      {agentSource ? <SwarmAgentPicker client={agentSource.client} sourceId={agentSource.serverId} workspaceId={workspaceId}
        onChecking={setCheckingAgent}
        scoped={agentSource.readScopedHosts ? { key: JSON.stringify(agentSource.hosts), read: agentSource.readScopedHosts } : undefined}
        disabled={!connected || saving || nodes.length >= baseBudget.maxChildren} group={group} onPick={addPlacements} /> : null}
      {hubPickerHost && (!hubNode || replaceOffer) ? <HubMeasurementPicker workspaceId={workspaceId} host={hubPickerHost} localSupported={!!hubMeasurementHost}
        pairedSource={pairedHubSource} selectionKey={pairedHubSource ? JSON.stringify([hubSelectionKey, topology]) : undefined}
        replacing={replaceOffer} disabled={!connected || saving || (!hubNode && nodes.length >= baseBudget.maxChildren)} onAdd={addHubMeasurement} /> : null}
      {hubNode ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
        {hubProblem || (replaceOffer ? "Copied workflows need a new Hub transfer." : "One Hub Research measurement is pinned to this draft.")}
      </Text> : null}
      <Text accessibilityRole="header" style={styles.heading}>Draft graph · {nodes.length} {nodes.length === 1 ? "node" : "nodes"}</Text>
      <Text style={styles.hint}>Choose one prerequisite to make a branch or several to make a join. Reordering changes the display order, while prerequisites control execution.</Text>
      {swarmPointerDrag ? <Text style={styles.hint}>Drag a node by its handle. Drop between cards to reorder, or on a card’s prerequisite target to connect it.</Text> : null}
      {nodes.map((node, index) => {
        const label = nodeLabel(node, index);
        const expanded = openPrerequisites === node.id;
        return (
          <Fragment key={node.id}>
            <SwarmDropZone mode="order" label={`swarm-before-${node.id}`} disabled={saving} onDrop={(id) => moveNode(id, node.id)} />
            <View style={[styles.card, { borderLeftColor: colors[node.kind] }]} testID={`swarm-editor-node-${node.id}`}>
              <View style={styles.row}>
                <SwarmDragHandle nodeId={node.id} title={label} disabled={saving} />
                <Text accessibilityRole="header" style={styles.cardTitle}>{label}</Text>
              </View>
              <Text style={styles.hint}>{node.kind} · {node.riskClass.toUpperCase()} · {topologies.find(([value]) => value === node.topology)?.[1]}</Text>
              {node.hubMeasurement ? <Text style={styles.hint}>Hub Research · {node.hubMeasurement.trigger} · {node.hostId}</Text> : null}
              {node.pairedMeasurement && node.hostId ? <Text style={styles.hint}>Pinned to {measurementHostName({
                serverId: node.hostId,
                label: measurementSource?.hosts.find((host) => host.serverId === node.hostId && host.registrationId === node.pairedMeasurement?.registrationId)?.label ?? "paired host",
              })}</Text> : null}
              {node.pairedAgent && node.hostId ? <Text style={styles.hint}>
                Pinned to {measurementHostName({ serverId: node.hostId,
                  label: agentSource?.hosts.find((host) => host.serverId === node.hostId && host.registrationId === node.pairedAgent?.registrationId)?.label ?? "Paired host" })}
                { ` · Workspace ${node.pairedAgent.workspaceId} · Workflow ${node.pairedAgent.swarmId} · Agent ${node.agentId} · ${node.provider} · ${node.reservedCents}¢ reserved` }
              </Text> : null}
              <TextInput
                ref={(input) => {
                  if (input) nodeNames.current.set(node.id, input);
                  else nodeNames.current.delete(node.id);
                }}
                value={node.title} editable={!saving && !node.pairedAgent} maxLength={256} style={styles.input}
                accessibilityLabel={`Node ${index + 1} name`}
                onChangeText={(value) => { if (!node.pairedAgent) updateNode(node.id, (current) => ({ ...current, title: value })); }}
              />
              <SwarmDropZone
                mode="prerequisite" label={`swarm-prerequisite-${node.id}`} disabled={saving}
                onDrop={(id) => {
                  const prerequisite = nodes.find((candidate) => candidate.id === id);
                  if (prerequisite) setPrerequisite(node, prerequisite, true);
                }}
              >
                Drop prerequisite for {label}
              </SwarmDropZone>
              <Text style={styles.hint}>
                {node.dependsOn.length ? `After ${node.dependsOn.map((id) => {
                  const at = nodes.findIndex((item) => item.id === id);
                  return at < 0 ? id : nodeLabel(nodes[at], at);
                }).join(", ")}` : "No prerequisites"}
              </Text>
              <View style={styles.row}>
                {node.pairedAgent ? null : <Action title={settingsNode === node.id ? "Hide node settings" : "Node settings"} label={`Node settings for ${label}`} expanded={settingsNode === node.id} disabled={saving} onPress={() => setSettingsNode(settingsNode === node.id ? null : node.id)} />}
                <Action title={expanded ? "Hide prerequisites" : "Choose prerequisites"} label={`Choose prerequisites for ${label}`} expanded={expanded} disabled={saving} onPress={() => setOpenPrerequisites(expanded ? null : node.id)} />
                <Action title="Move up" label={`Move ${label} up`} disabled={saving || index === 0} onPress={() => moveNode(node.id, nodes[index - 1].id)} />
                <Action title="Move down" label={`Move ${label} down`} disabled={saving || index === nodes.length - 1} onPress={() => moveNode(node.id, nodes[index + 2]?.id ?? null)} />
                <Action title="Remove" label={`Remove ${label}`} disabled={saving} onPress={() => {
                  focusAfterRemove.current = (nodes[index + 1] ?? nodes[index - 1])?.id ?? null;
                  groupedAgents.current.delete(node.id);
                  setNodes((current) => removeSwarmNode(current, node.id));
                  if (expanded) setOpenPrerequisites(null);
                  setNotice(`Removed ${nodeTitle(node)} and its connections.`);
                }} />
              </View>
              {!node.pairedAgent && settingsNode === node.id ? <View style={styles.options}>
                <Text style={styles.label}>Risk</Text>
                <View style={styles.row}>
                  {(["r0", "r1", "r2", "r3"] as const).filter((riskClass) => !(node.hubMeasurement || node.pairedMeasurement) || riskClass === "r3" || (riskClass === "r2" && node.riskClass !== "r3")).map((riskClass) => (
                    <Action key={riskClass} title={riskClass.toUpperCase()} label={`Risk ${riskClass.toUpperCase()} for ${label}`} disabled={saving} selected={node.riskClass === riskClass} onPress={() => updateNode(node.id, (current) => ({ ...current, riskClass }))} />
                  ))}
                </View>
                <Text style={styles.label}>Total attempts</Text>
                <View style={styles.row}>
                  {(node.hubMeasurement || node.pairedMeasurement ? [1] : [1, 2, 3]).map((maxAttempts) => (
                    <Action key={maxAttempts} title={String(maxAttempts)} label={`Allow ${maxAttempts} attempts for ${label}`} disabled={saving} selected={node.maxAttempts === maxAttempts} onPress={() => updateNode(node.id, (current) => ({ ...current, maxAttempts }))} />
                  ))}
                </View>
                <Text style={styles.label}>Required evidence</Text>
                <View style={styles.row}>
                  {swarmArtifactKinds.map((kind) => (
                    <CheckboxRow key={kind} checked={node.requiredArtifacts.includes(kind)} disabled={saving} accessibilityLabel={`Require ${artifactLabel(kind)} for ${label}`} style={[styles.action, styles.checkbox]} onToggle={() => updateNode(node.id, (current) => ({ ...current, requiredArtifacts: current.requiredArtifacts.includes(kind) ? current.requiredArtifacts.filter((item) => item !== kind) : [...current.requiredArtifacts, kind] }))}>
                      <Text style={styles.actionText}>{artifactLabel(kind)}</Text>
                    </CheckboxRow>
                  ))}
                </View>
                <Text style={styles.label}>Assignment</Text>
                {canAssign(node) ? <>
                  <View style={styles.row}>
                    <Action title="Manual handoff" label={`Manual handoff for ${label}`} selected={!node.agentId} disabled={saving} onPress={() => updateNode(node.id, (current) => ({ ...current, agentId: undefined, provider: undefined, prompt: undefined, reservedCents: undefined }))} />
                    {agents.map((agent) => (
                      <Action key={agent.id} title={`${agent.title} (${agent.provider})`} label={`Assign ${agent.title} to ${label}`} selected={node.agentId === agent.id} disabled={saving} onPress={() => updateNode(node.id, (current) => ({ ...current, agentId: agent.id, provider: agent.provider, reservedCents: agent.provider === "mock" ? 0 : current.provider === "mock" ? undefined : current.reservedCents }))} />
                    ))}
                  </View>
                  {node.agentId && !agents.some((agent) => agent.id === node.agentId) ? <Text style={styles.hint}>Assigned workspace agent unavailable: {node.agentId}</Text> : null}
                  {!node.agentId ? <Text style={styles.hint}>An operator will review and record the handoff.</Text> : <>
                    <Text style={styles.label}>Work instructions</Text>
                    <TextInput multiline maxLength={8192} editable={!saving} value={node.prompt ?? ""} accessibilityLabel={`Work instructions for ${label}`} style={styles.input} onChangeText={(prompt) => updateNode(node.id, (current) => ({ ...current, prompt }))} />
                    <Text style={styles.label}>Provider estimate in cents</Text>
                    <TextInput keyboardType="number-pad" editable={!saving} value={reservations[node.id] ?? (node.reservedCents === undefined ? "" : String(node.reservedCents))} accessibilityLabel={`Provider estimate for ${label}`} style={styles.input} onChangeText={(estimate) => setReservations((current) => ({ ...current, [node.id]: estimate }))} />
                  </>}
                </> : <Text style={styles.hint}>{node.hubMeasurement ? (node.pairedMeasurement ? "The Hub target stays fixed. Keep the result in Research on the destination." : "The Hub target stays fixed. Keep the result in Research before dependent steps can continue.") : node.pairedMeasurement ? "The selected host and measurement stay fixed. Review the result in Research on that host." : node.topology === "local" ? "This node is not dispatched to a local agent." : "This host topology is not connected to Swarm dispatch."}</Text>}
              </View> : null}
              {expanded ? <View style={styles.options}>
                {nodes.length === 1 ? <Text style={styles.hint}>Add another node to choose a prerequisite.</Text> : null}
                {nodes.map((candidate, at) => {
                  if (candidate.id === node.id) return null;
                  const checked = node.dependsOn.includes(candidate.id);
                  const cycle = !checked && !canAddPrerequisite(nodes, node.id, candidate.id);
                  const candidateLabel = nodeLabel(candidate, at);
                  return (
                    <CheckboxRow
                      key={candidate.id}
                      checked={checked}
                      accessibilityLabel={`${candidateLabel} prerequisite for ${label}${cycle ? " (would create a cycle)" : ""}`}
                      disabled={saving || cycle}
                      style={[styles.action, styles.checkbox, checked && styles.selected, (saving || cycle) && styles.disabled]}
                      onToggle={() => setPrerequisite(node, candidate, !checked)}
                    >
                      <Text style={styles.actionText}>{candidateLabel}{cycle ? " (would create a cycle)" : ""}</Text>
                    </CheckboxRow>
                  );
                })}
              </View> : null}
            </View>
          </Fragment>
        );
      })}
      <SwarmDropZone mode="order" label="swarm-order-end" disabled={saving} onDrop={(id) => moveNode(id, null)} />
      {nodes.length ? <Action title={showPreview ? "Hide graph preview" : "Preview execution graph"} expanded={showPreview} onPress={() => setShowPreview(!showPreview)} /> : null}
      {showPreview && nodes.length ? <SwarmGraph nodes={nodes} /> : null}
      <Text role="status" accessibilityLiveRegion="polite" style={styles.hint}>{notice}</Text>
      {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
      {source ? <Action title="Cancel editing copy" disabled={saving} onPress={onCancelCopy} /> : null}
      <Pressable accessibilityRole="button" disabled={saveDisabled} accessibilityState={{ disabled: saveDisabled, busy: saving || checkingPlacement }} onPress={() => void save()} style={[styles.primary, saveDisabled && styles.disabled]}>
        <Text style={styles.primaryText}>{saving ? "Saving…" : source ? "Save as new swarm" : "Create visual DAG"}</Text>
      </Pressable>
    </View>
  );
}

function Action({ title, label, selected, expanded, disabled, onPress }: {
  title: string;
  label?: string;
  selected?: boolean;
  expanded?: boolean;
  disabled?: boolean;
  onPress: () => void;
}) {
  return (
    <Pressable accessibilityRole="button" accessibilityLabel={label ?? title} accessibilityState={{ selected, expanded, disabled }} aria-expanded={expanded} disabled={disabled} onPress={onPress} style={[styles.action, selected && styles.selected, disabled && styles.disabled]}>
      <Text style={styles.actionText}>{title}</Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  editor: { padding: 16, borderRadius: 14, backgroundColor: "#1e2631", gap: 7 },
  heading: { color: "#f7f8fa", fontSize: 15, fontWeight: "700", marginTop: 5 },
  label: { color: "#aebccc", fontSize: 12, marginTop: 5 },
  hint: { color: "#aebccc", fontSize: 12, lineHeight: 17 },
  row: { flexDirection: "row", gap: 6, flexWrap: "wrap", alignItems: "center" },
  budgetField: { flex: 1, minWidth: 65 },
  input: { padding: 9, borderRadius: 8, borderWidth: 1, borderColor: "#66758a", color: "#f7f8fa", fontSize: 13 },
  action: { alignSelf: "flex-start", paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#2a3544", borderWidth: 1, borderColor: "transparent" },
  checkbox: { flexDirection: "row", gap: 8, alignItems: "center" },
  actionText: { color: "#edf2f8", fontSize: 12, fontWeight: "600" },
  selected: { backgroundColor: "#43321a", borderColor: "#f1b24a" },
  disabled: { opacity: 0.55 },
  options: { gap: 4, padding: 6, borderLeftWidth: 1, borderLeftColor: "#66758a" },
  card: { padding: 12, borderRadius: 10, gap: 7, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#465365", borderLeftWidth: 4 },
  cardTitle: { color: "#f7f8fa", fontSize: 13, fontWeight: "700", flexShrink: 1 },
  graph: { gap: 12, paddingVertical: 6 },
  column: { width: 180, gap: 6 },
  error: { color: "#ff9f9f", padding: 9, backgroundColor: "#3a1e24", borderRadius: 8, fontSize: 13 },
  primary: { alignItems: "center", paddingVertical: 12, borderRadius: 10, backgroundColor: "#f1b24a" },
  primaryText: { color: "#231b0e", fontWeight: "800", fontSize: 14 },
});
