import { useHostRuntimeSnapshot } from "@/runtime/host-runtime";
import { SharedMemorySearch } from "./shared-memory-search";
import { saveMemoryExport } from "./save-memory-export";
import type { DaemonClient } from "@getpaseo/client";
import type {
  MemoryAccess,
  MemoryExportScope,
  MemoryRecord,
  MemoryRetentionPreview,
  MemorySearchHit,
} from "@getpaseo/protocol/memory";
import { randomUUID } from "expo-crypto";
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ActivityIndicator,
  Modal,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";

type Props = {
  serverId: string;
  client: DaemonClient | null;
  workspaceId: string;
  connected: boolean;
  visible: boolean;
  onClose: () => void;
};

function makeRecord(workspaceId: string, title: string, body: string): MemoryRecord {
  const now = new Date().toISOString();
  return {
    id: "memory_" + randomUUID(),
    workspaceId,
    scope: "workspace",
    scopeId: workspaceId,
    title,
    body,
    revision: 1,
    createdAt: now,
    updatedAt: now,
    citations: [],
  };
}

function retentionDate(timestamp: string): string {
  const date = new Date(timestamp);
  return Number.isNaN(date.valueOf()) ? timestamp : date.toISOString().slice(0, 10);
}

function Action({
  children,
  onPress,
  disabled = false,
  variant = "default",
  label,
}: {
  children: ReactNode;
  onPress: () => void;
  disabled?: boolean;
  variant?: "default" | "primary" | "danger";
  label?: string;
}) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      accessibilityState={{ disabled }}
      disabled={disabled}
      onPress={onPress}
      style={[styles.button, variant === "primary" && styles.primary, variant === "danger" && styles.danger, disabled && styles.disabled]}
    >
      <Text style={[styles.buttonText, variant === "primary" && styles.primaryText]}>{children}</Text>
    </Pressable>
  );
}

export function MemoryPanel({ visible, ...props }: Props) {
  if (!visible) return null;
  return <ScopedMemoryPanel {...props} />;
}

function ScopedMemoryPanel({ serverId, ...props }: Omit<Props, "visible">) {
  const runtime = useHostRuntimeSnapshot(serverId);
  const scope = JSON.stringify([
    serverId, props.workspaceId, runtime?.connectionEpoch, props.connected,
  ]);
  const info = props.client?.getLastServerInfoMessage?.();
  if (props.connected && props.client && info?.serverId === serverId && info.pairedSharedMemory === 1) {
    return <Modal visible transparent animationType="fade" onRequestClose={props.onClose}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal aria-modal>
          <View style={styles.header}>
            <View style={styles.heading}>
              <Text style={styles.eyebrow}>MEMORY</Text>
              <Text accessibilityRole="header" style={styles.title}>Paired workspace</Text>
              <Text style={styles.hint}>Read notes shared by this workspace. Private notes stay on the host.</Text>
            </View>
            <Action onPress={props.onClose} label="Close memory">×</Action>
          </View>
          <ScrollView contentContainerStyle={styles.content} keyboardShouldPersistTaps="handled">
            <SharedMemorySearch key={scope} workspaceId={props.workspaceId} client={props.client} />
          </ScrollView>
        </View>
      </View>
    </Modal>;
  }
  return <OpenMemoryPanel key={scope} {...props} />;
}

function OpenMemoryPanel({ client, workspaceId, connected, onClose }: Omit<Props, "visible" | "serverId">) {
  const [authorization, setAuthorization] = useState<{
    client: DaemonClient;
    access: MemoryAccess;
  } | null>(null);
  const access = connected && authorization?.client === client ? authorization?.access : undefined;
  const [query, setQuery] = useState("");
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [compactBody, setCompactBody] = useState("");
  const [compacting, setCompacting] = useState<MemoryRecord | null>(null);
  const [deleting, setDeleting] = useState<MemoryRecord | null>(null);
  const [hits, setHits] = useState<MemorySearchHit[]>([]);
  const [searched, setSearched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [before, setBefore] = useState("");
  const [preview, setPreview] = useState<MemoryRetentionPreview | null>(null);
  const active = useRef(0);
  const running = useRef(false);

  useLayoutEffect(() => () => {
    active.current += 1;
    running.current = false;
  }, [client, connected, workspaceId]);

  useEffect(() => {
    const generation = active.current;
    setAuthorization(null);
    setTitle("");
    setBody("");
    setQuery("");
    setBefore("");
    setCompactBody("");
    setError(null);
    setStatus(null);
    setBusy(false);
    setPreview(null);
    setDeleting(null);
    setCompacting(null);
    setHits([]);
    setSearched(false);
    if (connected && client) {
      void client.getMemoryAccess(workspaceId).then(
        (access) => {
          if (generation === active.current) setAuthorization({ client, access });
        },
        (error: unknown) => {
          if (generation === active.current) {
            setError(error instanceof Error && error.message === "collaboration requires an authenticated subject"
              ? "A host password does not grant access to workspace memory. Open this workspace on the host to manage its memory."
              : "Workspace memory is unavailable on this connection.");
          }
        },
      );
    }
  }, [client, connected, workspaceId]);

  function run(task: (session: DaemonClient, current: () => boolean) => Promise<void>) {
    if (!client || !connected || !access || running.current) return;
    running.current = true;
    const generation = active.current;
    const current = () => generation === active.current;
    setBusy(true);
    setError(null);
    setStatus(null);
    void task(client, current)
      .catch((caught: unknown) => {
        if (current()) setError(caught instanceof Error ? caught.message : "Could not manage memory.");
      })
      .finally(() => {
        if (current()) {
          running.current = false;
          setBusy(false);
        }
      });
  }

  function search(searchTerm: string) {
    if (!searchTerm.trim()) return;
    run(async (session, current) => {
      const result = await session.searchMemory({ workspaceId, query: searchTerm.trim() });
      if (!current()) return;
      setHits(result.hits);
      setSearched(true);
      setCompacting(null);
      setDeleting(null);
    });
  }

  function create() {
    run(async (session, current) => {
      const { record } = await session.createMemory(makeRecord(workspaceId, title.trim(), body.trim()));
      if (!current()) return;
      setTitle("");
      setBody("");
      setHits((items) => [{ record, snippet: record.body, rank: 0 }, ...items]);
      setStatus("Saved local memory.");
    });
  }

  function exportScope(scope: MemoryExportScope) {
    run(async (session, current) => {
      const result = await session.exportMemory({ workspaceId, scope });
      if (!current()) return;
      if (result.workspaceId !== workspaceId || result.scope !== scope || result.records.some(
        (record) => record.workspaceId !== workspaceId || (record.scope === "shared") !== (scope === "shared"),
      )) {
        throw new Error("The host returned notes outside this export scope.");
      }
      await saveMemoryExport(scope, workspaceId, result.records, current);
      // Native share sheets can resolve after either a share or a dismissal.
      if (current() && Platform.OS === "web") {
        setStatus(result.records.length + (result.records.length === 1 ? " note prepared for download." : " notes prepared for download."));
      }
    });
  }

  function reviewRetention() {
    setPreview(null);
    run(async (session, current) => {
      const result = await session.previewMemoryRetention({ workspaceId, before });
      if (current()) setPreview(result);
    });
  }

  function applyRetention() {
    if (!preview?.previewToken) return;
    const previewToken = preview.previewToken;
    setPreview(null);
    run(async (session, current) => {
      const result = await session.applyMemoryRetention({ workspaceId, previewToken });
      if (!current()) return;
      const ids = new Set(preview.entries.map((entry) => entry.id));
      setHits((items) => items.filter((item) => !ids.has(item.record.id)));
      setCompacting(null);
      setDeleting(null);
      setStatus(result.deleted + (result.deleted === 1 ? " local note deleted." : " local notes deleted."));
    });
  }

  function updateHit(record: MemoryRecord) {
    setHits((items) => items.map((item) =>
      item.record.id === record.id ? { ...item, record, snippet: record.body } : item
    ));
  }

  const disabled = !connected || !client || !access || busy;

  return (
    <Modal visible transparent animationType="fade" onRequestClose={onClose}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal aria-modal>
          <View style={styles.header}>
            <View style={styles.heading}>
              <Text style={styles.eyebrow}>MEMORY</Text>
              <Text accessibilityRole="header" style={styles.title}>Workspace memory</Text>
              <Text style={styles.hint}>Search notes, revise summaries, and manage what this workspace keeps.</Text>
            </View>
            <Action onPress={onClose} label="Close memory">×</Action>
          </View>
          <ScrollView contentContainerStyle={styles.content} keyboardShouldPersistTaps="handled">
            {!connected ? <Text style={styles.notice}>Reconnect to manage memory.</Text> : null}
            {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
            {status ? <Text accessibilityLiveRegion="polite" style={styles.notice}>{status}</Text> : null}
            {busy && connected ? <ActivityIndicator accessibilityLabel="Working with memory" color="#f1b24a" /> : null}
            {connected && !access && !error ? (
              <ActivityIndicator accessibilityLabel="Checking memory access" color="#f1b24a" />
            ) : null}
            {access && !access.canSearch ? (
              <Text style={styles.notice}>You do not have permission to search workspace memory.</Text>
            ) : null}
            {access?.canSearch ? <View style={styles.search}>
              <TextInput
                value={query}
                onChangeText={setQuery}
                onSubmitEditing={() => search(query)}
                style={styles.input}
                placeholder="Search this workspace"
                placeholderTextColor="#8f9baa"
                accessibilityLabel="Memory search"
                maxLength={512}
              />
              <Action onPress={() => search(query)} disabled={disabled || !query.trim()}>Search</Action>
            </View> : null}
            {access?.canSearch && searched && !hits.length ? <Text style={styles.hint}>No workspace memory matched that search.</Text> : null}
            {access?.canSearch ? hits.map(({ record, snippet }) => (
              <View key={record.id} style={styles.sectionCard}>
                <Text style={styles.section}>{record.title}</Text>
                <Text style={styles.hint}>{snippet || record.body}</Text>
                <Text style={styles.hint}>
                  {record.scope === "shared" ? "Shared" : "Local"} · revision {record.revision}
                  {record.citations.length ? " · " + record.citations.length + (record.citations.length === 1 ? " citation" : " citations") : ""}
                </Text>
                {access.canCompact && compacting?.id === record.id ? (
                  <View style={styles.inset}>
                    <TextInput
                      value={compactBody}
                      onChangeText={setCompactBody}
                      style={[styles.input, styles.body]}
                      placeholder="Write a replacement summary"
                      placeholderTextColor="#8f9baa"
                      multiline
                      accessibilityLabel="Memory compaction summary"
                      maxLength={65_536}
                    />
                    <View style={styles.actions}>
                      <Action variant="primary" disabled={disabled || !compactBody.trim()} onPress={() => run(async (session, current) => {
                        const result = await session.compactMemory({
                          record: { ...compacting, body: compactBody.trim() },
                          expectedRevision: compacting.revision,
                        });
                        if (!current()) return;
                        updateHit(result.record);
                        setCompacting(null);
                        setPreview(null);
                      })}>Save revision</Action>
                      <Action disabled={busy && connected} onPress={() => setCompacting(null)}>Cancel compaction</Action>
                    </View>
                  </View>
                ) : access.canDelete && deleting?.id === record.id ? (
                  <View style={styles.inset}>
                    <Text accessibilityLiveRegion="polite" style={styles.hint}>
                      Permanently delete "{deleting.title}"? This cannot be undone.
                    </Text>
                    <View style={styles.actions}>
                      <Action variant="danger" disabled={disabled} onPress={() => run(async (session, current) => {
                        const result = await session.deleteMemory(deleting.id, deleting.revision);
                        if (!current()) return;
                        if (result.memoryId !== deleting.id || !result.deleted) {
                          throw new Error("The host did not confirm this note was deleted.");
                        }
                        setHits((items) => items.filter((item) => item.record.id !== deleting.id));
                        setDeleting(null);
                        setPreview(null);
                        setStatus("Memory deleted.");
                      })}>Confirm note deletion</Action>
                      <Action disabled={busy && connected} onPress={() => setDeleting(null)}>Cancel deletion</Action>
                    </View>
                  </View>
                ) : (
                  <View style={styles.actions}>
                    {access.canPromote && record.scope !== "shared" ? (
                      <Action disabled={disabled} label={"Promote " + record.title} onPress={() => run(async (session, current) => {
                        const result = await session.promoteMemory(record.id);
                        if (!current()) return;
                        updateHit(result.record);
                        setPreview(null);
                      })}>Promote</Action>
                    ) : null}
                    {access.canCompact ? <Action disabled={disabled} label={"Compact " + record.title} onPress={() => {
                      setDeleting(null);
                      setCompacting(record);
                      setCompactBody(record.body);
                    }}>Compact</Action> : null}
                    {access.canDelete ? <Action disabled={disabled} label={"Delete " + record.title} onPress={() => {
                      setCompacting(null);
                      setDeleting(record);
                    }}>Delete…</Action> : null}
                  </View>
                )}
              </View>
            )) : null}
            {access?.canCreateLocal ? <View style={styles.sectionCard}>
              <Text accessibilityRole="header" style={styles.section}>Save a local note</Text>
              <TextInput value={title} onChangeText={setTitle} style={styles.input} placeholder="Title" placeholderTextColor="#8f9baa" accessibilityLabel="Memory title" maxLength={256} />
              <TextInput value={body} onChangeText={setBody} style={[styles.input, styles.body]} placeholder="What should this workspace remember?" placeholderTextColor="#8f9baa" multiline accessibilityLabel="Memory body" maxLength={65_536} />
              <Action onPress={create} variant="primary" disabled={disabled || !title.trim() || !body.trim()}>Save local memory</Action>
            </View> : null}
            {access?.canExportLocal || access?.canExportShared ? <View style={styles.sectionCard}>
              <Text accessibilityRole="header" style={styles.section}>Export memory</Text>
              <Text style={styles.hint}>Save notes and their citations as JSON. Shared export requires an admin.</Text>
              <View style={styles.actions}>
                {access.canExportLocal ? <Action onPress={() => exportScope("local")} disabled={disabled}>Export local notes</Action> : null}
                {access.canExportShared ? <Action onPress={() => exportScope("shared")} disabled={disabled}>Export shared notes</Action> : null}
              </View>
            </View> : null}
            {access?.canRetainLocal ? <View style={styles.sectionCard}>
              <Text accessibilityRole="header" style={styles.section}>Remove older local notes</Text>
              <Text style={styles.hint}>
                Review notes last updated before the date below (midnight UTC). Shared notes are kept.
              </Text>
              <Text style={styles.hint}>Keep notes updated on or after (YYYY-MM-DD)</Text>
              <TextInput
                value={before}
                onChangeText={(value) => { setBefore(value); setPreview(null); }}
                editable={!busy}
                style={styles.input}
                placeholder="YYYY-MM-DD"
                placeholderTextColor="#8f9baa"
                accessibilityLabel="Retention cutoff date (YYYY-MM-DD)"
                autoCapitalize="none"
                autoCorrect={false}
                maxLength={10}
              />
              <Action onPress={reviewRetention} disabled={disabled || !/^\d{4}-\d{2}-\d{2}$/.test(before)}>Preview retention</Action>
              {preview ? (
                <View style={styles.inset}>
                  <Text accessibilityLiveRegion="polite" style={styles.section}>
                    {preview.entries.length
                      ? "Review " + preview.entries.length + (preview.entries.length === 1 ? " local note" : " local notes")
                      : "No local notes match this date."}
                  </Text>
                  {preview.entries.map((entry) => (
                    <Text key={entry.id} style={styles.hint}>{entry.title} · updated {retentionDate(entry.updatedAt)}</Text>
                  ))}
                  {preview.hasMore ? <Text style={styles.hint}>More notes match. Run another preview to review the next batch.</Text> : null}
                  {preview.previewToken ? (
                    <>
                      <Text style={styles.hint}>Deletion is permanent. This preview expires after five minutes.</Text>
                      <View style={styles.actions}>
                        <Action variant="danger" onPress={applyRetention} disabled={disabled}>Delete reviewed notes</Action>
                        <Action onPress={() => setPreview(null)} disabled={busy && connected}>Cancel preview</Action>
                      </View>
                    </>
                  ) : null}
                </View>
              ) : null}
            </View> : null}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const styles = StyleSheet.create({
  backdrop: { flex: 1, alignItems: "center", justifyContent: "center", padding: 16, backgroundColor: "rgba(8,12,18,.68)" },
  panel: { width: "100%", maxWidth: 760, maxHeight: "94%", borderRadius: 18, backgroundColor: "#161b22", borderWidth: 1, borderColor: "#303946", overflow: "hidden" },
  header: { flexDirection: "row", alignItems: "flex-start", gap: 12, padding: 20, borderBottomWidth: 1, borderBottomColor: "#2a323e" },
  heading: { flex: 1, gap: 4 },
  eyebrow: { color: "#f1b24a", fontSize: 11, fontWeight: "800", letterSpacing: 1.6 },
  title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700" },
  content: { padding: 20, gap: 12 },
  notice: { color: "#ffd27e", backgroundColor: "#332814", borderRadius: 10, padding: 12 },
  error: { color: "#ffb1b1", backgroundColor: "#3a1e24", borderRadius: 10, padding: 12 },
  search: { flexDirection: "row", gap: 8 },
  input: { flex: 1, minHeight: 44, padding: 10, borderRadius: 9, borderWidth: 1, borderColor: "#616f83", color: "#f7f8fa" },
  body: { minHeight: 86, textAlignVertical: "top" },
  sectionCard: { padding: 16, borderRadius: 14, backgroundColor: "#1e2631", gap: 8 },
  inset: { padding: 10, borderRadius: 10, backgroundColor: "#263343", gap: 8 },
  section: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" },
  hint: { color: "#b2becb", fontSize: 13, lineHeight: 19 },
  primary: { backgroundColor: "#f1b24a" },
  primaryText: { color: "#231b0e" },
  button: { minHeight: 44, minWidth: 44, justifyContent: "center", alignItems: "center", paddingHorizontal: 12, paddingVertical: 8, borderRadius: 8, backgroundColor: "#344255" },
  danger: { backgroundColor: "#733a41" },
  disabled: { opacity: 0.52 },
  buttonText: { color: "#f0f4f8", fontSize: 13, fontWeight: "700" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
});
