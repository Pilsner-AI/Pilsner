import type { DaemonClient } from "@getpaseo/client";
import type { SwarmDefinition, SwarmNode } from "@getpaseo/protocol/swarm";
import { useCallback, useEffect, useMemo, useState } from "react";
import { ActivityIndicator, Modal, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";

type SwarmPanelProps = {
  client: DaemonClient | null;
  workspaceId: string;
  connected: boolean;
  visible: boolean;
  onClose: () => void;
};

const NODE_COLORS: Record<SwarmNode["kind"], string> = {
  analysis: "#6ea8fe", coding: "#f1b24a", testing: "#62d69a", review: "#c59bff", git: "#ff9f9f",
  terminal: "#9ba7b5", browser: "#7dd3fc", provider: "#fca5a5", evaluation: "#a7f3d0", approval: "#fde68a", artifact: "#d7dee8",
};

function defaultDefinition(workspaceId: string): SwarmDefinition {
  const now = new Date().toISOString();
  return {
    id: `swarm_${Date.now()}`,
    workspaceId,
    ownerId: "local-owner",
    title: "New development swarm",
    nodes: [
      { id: "analyze", title: "Analyze task", kind: "analysis", dependsOn: [], riskClass: "r0", maxAttempts: 3, requiredArtifacts: ["summary"] },
      { id: "implement", title: "Implement changes", kind: "coding", dependsOn: ["analyze"], riskClass: "r1", maxAttempts: 3, requiredArtifacts: ["diff"] },
      { id: "verify", title: "Run verification", kind: "testing", dependsOn: ["implement"], riskClass: "r1", maxAttempts: 3, requiredArtifacts: ["test-report"] },
    ],
    budget: { wallClockSeconds: 7200, providerBudgetCents: 5000, maxParallel: 16, maxChildren: 64, maxDepth: 16 },
    autoApproveThrough: 2,
    evaluatorRequired: true,
    createdAt: now,
    updatedAt: now,
  };
}

export function SwarmPanel({ client, workspaceId, connected, visible, onClose }: SwarmPanelProps) {
  const [swarms, setSwarms] = useState<SwarmDefinition[]>([]);
  const [selected, setSelected] = useState<SwarmDefinition | null>(null);
  const [title, setTitle] = useState("New development swarm");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!client || !connected) return;
    setLoading(true);
    setError(null);
    try {
      const result = await client.listSwarms(workspaceId);
      setSwarms(result.swarms);
      setSelected((current) => current && result.swarms.some((item) => item.id === current.id) ? result.swarms.find((item) => item.id === current.id) ?? current : result.swarms[0] ?? null);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not load swarms");
    } finally {
      setLoading(false);
    }
  }, [client, connected, workspaceId]);

  useEffect(() => { if (visible) void load(); }, [load, visible]);

  const create = useCallback(async () => {
    if (!client || !connected) return;
    setSaving(true); setError(null);
    try {
      const definition = { ...defaultDefinition(workspaceId), title: title.trim() || "New development swarm" };
      const result = await client.createSwarm(definition);
      setSwarms((current) => [result.swarm, ...current]);
      setSelected(result.swarm);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not create swarm");
    } finally { setSaving(false); }
  }, [client, connected, title, workspaceId]);

  const control = useCallback(async (action: "run" | "pause" | "resume" | "cancel") => {
    if (!client || !connected || !selected) return;
    setError(null);
    try { await client.controlSwarm({ swarmId: selected.id, action }); await load(); }
    catch (caught) { setError(caught instanceof Error ? caught.message : "Could not update swarm"); }
  }, [client, connected, load, selected]);

  const nodeColumns = useMemo(() => {
    if (!selected) return [] as SwarmNode[][];
    const remaining = new Map(selected.nodes.map((node) => [node.id, node]));
    const columns: SwarmNode[][] = [];
    while (remaining.size) {
      const ready = [...remaining.values()].filter((node) => node.dependsOn.every((dependency) => !remaining.has(dependency)));
      if (!ready.length) { columns.push([...remaining.values()]); break; }
      columns.push(ready);
      for (const node of ready) remaining.delete(node.id);
    }
    return columns;
  }, [selected]);

  return (
    <Modal visible={visible} transparent animationType="fade" onRequestClose={onClose}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal>
          <View style={styles.header}>
            <View><Text style={styles.eyebrow}>SWARMS</Text><Text style={styles.title}>Coordinate agent work</Text><Text style={styles.subtitle}>Visual DAG control for this workspace</Text></View>
            <Pressable onPress={onClose} style={styles.close} accessibilityRole="button" accessibilityLabel="Close swarm panel"><Text style={styles.closeText}>×</Text></Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.content}>
            {!connected ? <Text style={styles.notice}>Reconnect to manage swarms.</Text> : null}
            {error ? <Text style={styles.error}>{error}</Text> : null}
            {loading ? <ActivityIndicator color="#f1b24a" /> : null}
            <View style={styles.builder}>
              <Text style={styles.sectionTitle}>Create a swarm</Text>
              <TextInput value={title} onChangeText={setTitle} placeholder="Swarm name" placeholderTextColor="#748091" style={styles.input} accessibilityLabel="Swarm name" />
              <View style={styles.budgetRow}><Text style={styles.budgetLabel}>Budget</Text><Text style={styles.budgetValue}>120 min · $50 · 16 parallel</Text></View>
              <Text style={styles.hint}>R0–R2 can run automatically when policy allows. R3 actions pause for approval.</Text>
              <Pressable disabled={!connected || saving} onPress={() => void create()} style={styles.primary}><Text style={styles.primaryText}>{saving ? "Creating…" : "Create visual DAG"}</Text></Pressable>
            </View>
            {swarms.length ? <ScrollView horizontal contentContainerStyle={styles.swarmTabs}>{swarms.map((swarm) => <Pressable key={swarm.id} onPress={() => setSelected(swarm)} style={[styles.swarmTab, selected?.id === swarm.id && styles.swarmTabSelected]}><Text style={styles.swarmTabText}>{swarm.title}</Text></Pressable>)}</ScrollView> : null}
            {selected ? <View style={styles.graphCard}>
              <View style={styles.graphHeader}><View><Text style={styles.sectionTitle}>{selected.title}</Text><Text style={styles.hint}>{selected.nodes.length} nodes · evaluator {selected.evaluatorRequired ? "required" : "optional"}</Text></View><View style={styles.controlRow}><Pressable onPress={() => void control("run")} style={styles.smallButton}><Text style={styles.smallText}>Run</Text></Pressable><Pressable onPress={() => void control("pause")} style={styles.smallButton}><Text style={styles.smallText}>Pause</Text></Pressable><Pressable onPress={() => void control("cancel")} style={styles.smallButtonDanger}><Text style={styles.smallText}>Stop</Text></Pressable></View></View>
              <ScrollView horizontal contentContainerStyle={styles.graph}><View style={styles.graphColumns}>{nodeColumns.map((column, index) => <View key={index} style={styles.column}>{column.map((node) => <View key={node.id} style={[styles.node, { borderLeftColor: NODE_COLORS[node.kind] }]}><Text style={styles.nodeTitle}>{node.title}</Text><Text style={styles.nodeMeta}>{node.kind} · {node.riskClass.toUpperCase()}</Text>{node.dependsOn.length ? <Text style={styles.nodeDeps}>after {node.dependsOn.join(", ")}</Text> : null}</View>)}</View>)}</View></ScrollView>
            </View> : <Text style={styles.empty}>Create a swarm to start drawing its execution graph.</Text>}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const styles = StyleSheet.create({
  backdrop: { flex: 1, alignItems: "center", justifyContent: "center", padding: 24, backgroundColor: "rgba(8, 12, 18, 0.68)" },
  panel: { width: "100%", maxWidth: 760, maxHeight: "94%", borderRadius: 18, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", overflow: "hidden" },
  header: { flexDirection: "row", justifyContent: "space-between", alignItems: "flex-start", padding: 24, borderBottomWidth: 1, borderBottomColor: "#2a323e" },
  eyebrow: { color: "#f1b24a", fontSize: 11, fontWeight: "800", letterSpacing: 1.6 }, title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700", marginTop: 5 }, subtitle: { color: "#8f9baa", fontSize: 13, marginTop: 5 },
  close: { width: 34, height: 34, alignItems: "center", justifyContent: "center", borderRadius: 17, backgroundColor: "#222a35" }, closeText: { color: "#dce3eb", fontSize: 24, lineHeight: 25 }, content: { padding: 24, gap: 12 }, notice: { color: "#f1b24a", backgroundColor: "#332814", borderRadius: 10, padding: 12, fontSize: 13 }, error: { color: "#ff9f9f", backgroundColor: "#3a1e24", borderRadius: 10, padding: 12, fontSize: 13 },
  builder: { padding: 16, borderRadius: 14, backgroundColor: "#1e2631" }, sectionTitle: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" }, input: { marginTop: 12, padding: 11, borderRadius: 9, borderWidth: 1, borderColor: "#465365", color: "#f7f8fa", fontSize: 14 }, budgetRow: { flexDirection: "row", justifyContent: "space-between", marginTop: 12 }, budgetLabel: { color: "#9ba7b5", fontSize: 13 }, budgetValue: { color: "#ffd27e", fontSize: 13, fontWeight: "700" }, hint: { color: "#8f9baa", fontSize: 12, lineHeight: 17, marginTop: 6 }, primary: { alignItems: "center", paddingVertical: 12, marginTop: 14, borderRadius: 10, backgroundColor: "#f1b24a" }, primaryText: { color: "#231b0e", fontWeight: "800", fontSize: 14 },
  swarmTabs: { gap: 8 }, swarmTab: { paddingHorizontal: 13, paddingVertical: 9, borderRadius: 999, backgroundColor: "#222a35" }, swarmTabSelected: { backgroundColor: "#43321a", borderWidth: 1, borderColor: "#f1b24a" }, swarmTabText: { color: "#d7dee8", fontSize: 12, fontWeight: "600" }, graphCard: { padding: 16, borderRadius: 14, backgroundColor: "#1b222c" }, graphHeader: { flexDirection: "row", justifyContent: "space-between", gap: 12 }, controlRow: { flexDirection: "row", gap: 6 }, smallButton: { paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#2a3544" }, smallButtonDanger: { paddingHorizontal: 10, paddingVertical: 8, borderRadius: 8, backgroundColor: "#4a2429" }, smallText: { color: "#dce3eb", fontSize: 12, fontWeight: "700" }, graph: { paddingTop: 16 }, graphColumns: { flexDirection: "row", gap: 18 }, column: { width: 180, gap: 10 }, node: { padding: 12, borderRadius: 10, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", borderLeftWidth: 4 }, nodeTitle: { color: "#f7f8fa", fontSize: 13, fontWeight: "700" }, nodeMeta: { color: "#b7c1ce", fontSize: 11, marginTop: 4 }, nodeDeps: { color: "#748091", fontSize: 10, marginTop: 4 }, empty: { color: "#9ba7b5", fontSize: 14, paddingVertical: 16 },
});
