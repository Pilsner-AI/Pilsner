import type { DaemonClient } from "@getpaseo/client";
import {
  SharedMemoryAccessResponseSchema, SharedMemoryExportResponseSchema, SharedMemorySearchResponseSchema,
  type SharedMemoryExportGrant, type SharedMemoryHit,
} from "@getpaseo/protocol/memory";
import { randomUUID } from "expo-crypto";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, TextInput, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import type { RelayLink } from "@/devices/native-relay-link-contract";
import { Button } from "./ui/button";
import { saveMemoryExport } from "./save-memory-export";

type Source = { client: DaemonClient } | { link: RelayLink; registrationId: string };
type Props = Source & { workspaceId: string; onAccessLost?: () => void };

export function SharedMemorySearch(props: Props) {
  const { workspaceId } = props;
  const source = "client" in props ? props.client : props.link;
  const registration = "link" in props ? props.registrationId : null;
  const [phase, setPhase] = useState<"closed" | "checking" | "denied" | "ready" | "searching" | "exporting">("closed");
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SharedMemoryHit[] | null>(null);
  const [exportGrant, setExportGrant] = useState<SharedMemoryExportGrant | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [exportError, setExportError] = useState(false);
  const generation = useRef(0);
  const active = useRef(false);
  const busy = phase === "checking" || phase === "searching" || phase === "exporting";
  const term = query.trim();
  const invalid = new TextEncoder().encode(term).length > 256 || term.includes("\0");

  function clear() {
    generation.current++;
    active.current = false;
    setHits(null);
    setQuery("");
    setExportGrant(null);
    setConfirming(false);
    setExportError(false);
    setPhase("closed");
  }
  useLayoutEffect(() => {
    clear();
    return () => { generation.current++; };
  }, [source, registration, workspaceId]);

  async function read(search: boolean) {
    if ((active.current && (search || phase !== "exporting")) ||
        (search && (phase !== "ready" || !term || invalid))) return;
    const current = ++generation.current;
    const requestId = randomUUID();
    const scope = { requestId, workspaceId };
    const request = search
      ? { ...scope, type: "workspace.memory.shared.search.request" as const, query: term, limit: 12 }
      : { ...scope, type: "workspace.memory.shared.access.request" as const };
    active.current = true;
    setConfirming(false);
    setExportError(false);
    if (!search) setExportGrant(null);
    setPhase(search ? "searching" : "checking");
    setHits(null);
    try {
      let message: unknown;
      if ("link" in props) {
        const reply = await props.link({ op: "memory", registrationId: props.registrationId, request });
        if (!reply.ok) throw new Error();
        message = reply.result;
      } else {
        message = request.type === "workspace.memory.shared.search.request"
          ? { type: "workspace.memory.shared.search.response", payload: await props.client.searchSharedMemory(request) }
          : { type: "workspace.memory.shared.access.response", payload: await props.client.getSharedMemoryAccess(workspaceId, requestId) };
      }
      if (current !== generation.current) return;
      const payload = (search ? SharedMemorySearchResponseSchema : SharedMemoryAccessResponseSchema).parse(message).payload;
      if (payload.workspaceId !== workspaceId || payload.requestId !== requestId ||
          ("canSearch" in payload && !payload.canSearch)) throw new Error();
      if ("hits" in payload) {
        if (payload.hits.length > 12 || new Set(payload.hits.map(hit => hit.id)).size !== payload.hits.length ||
            payload.hits.some(hit => Array.from(hit.excerpt).length > 240)) throw new Error();
        setHits(payload.hits);
      } else {
        setExportGrant(payload.exportGrant ?? null);
      }
      setPhase("ready");
    } catch {
      if (current !== generation.current) return;
      setQuery("");
      setHits(null);
      setExportGrant(null);
      setPhase("denied");
      props.onAccessLost?.();
    } finally {
      if (current === generation.current) active.current = false;
    }
  }

  async function exportSharedNotes() {
    if (active.current || phase !== "ready" || !confirming || !exportGrant) return;
    const requestId = randomUUID();
    const request = { type: "workspace.memory.shared.export.request" as const, requestId, workspaceId, exportGrant };
    const launched = ++generation.current;
    const current = () => launched === generation.current;
    active.current = true;
    setConfirming(false);
    setExportError(false);
    setPhase("exporting");
    try {
      let message: unknown;
      if ("link" in props) {
        const reply = await props.link({ op: "memory", registrationId: props.registrationId, request });
        if (!reply.ok) throw new Error();
        message = reply.result;
      } else {
        message = {
          type: "workspace.memory.shared.export.response",
          payload: await props.client.exportSharedMemory(request),
        };
      }
      if (!current()) return;
      const { payload } = SharedMemoryExportResponseSchema.parse(message);
      if (payload.workspaceId !== workspaceId || payload.requestId !== requestId ||
          payload.exportGrant.membershipId !== exportGrant.membershipId ||
          payload.exportGrant.revision !== exportGrant.revision) throw new Error();
      try {
        await saveMemoryExport("shared", workspaceId, payload.records, current);
      } catch {
        if (current()) setExportError(true);
      }
      if (current()) setPhase("ready");
    } catch {
      if (!current()) return;
      setExportGrant(null);
      setHits(null);
      setQuery("");
      setExportError(true);
      setPhase("denied");
      props.onAccessLost?.();
    } finally {
      if (current()) active.current = false;
    }
  }

  if (phase === "closed") return <Button variant="secondary" onPress={() => void read(false)}>Open shared memory</Button>;
  return <View style={styles.section}>
    <View style={styles.header}>
      <Text accessibilityRole="header" style={styles.heading}>Shared memory</Text>
      <Button variant="ghost" size="sm" accessibilityLabel="Close shared memory" onPress={clear}>Close</Button>
    </View>
    {exportError ? <Text accessibilityRole="alert" style={styles.note}>
      Could not export shared notes. Refresh memory access and try again.
    </Text> : null}
    {phase === "denied" && !exportError ? <Text accessibilityRole="alert" style={styles.note}>
      Shared memory is unavailable. Ask the workspace owner for access.
    </Text> : null}
    {phase === "ready" || phase === "searching" || phase === "exporting" ? <>
      {!confirming ? <>
        <Text style={styles.note}>Search the 256 most recent notes shared in this workspace. Results show short excerpts.</Text>
        <TextInput accessibilityLabel="Search shared notes" value={query} style={styles.input}
          editable={!busy} autoCapitalize="none" autoCorrect={false} maxLength={256}
          placeholder="Search shared notes" placeholderTextColor="#87909e" returnKeyType="search"
          onChangeText={value => { setQuery(value); setHits(null); }} onSubmitEditing={() => void read(true)} />
        {invalid ? <Text accessibilityRole="alert" style={styles.note}>Shorten the search to 256 bytes or fewer.</Text> : null}
        <Button disabled={busy || !term || invalid} loading={phase === "searching"} onPress={() => void read(true)}>Search memory</Button>
      </> : null}
      {exportGrant ? <View style={styles.export}>
        {confirming ? <>
          <Text accessibilityRole="header" style={styles.heading}>Export all shared notes?</Text>
          <Text style={styles.note}>
            The JSON file includes full titles and text from this workspace, regardless of your search.
            It excludes private notes, source metadata and citations.
          </Text>
          <View style={styles.header}>
            <Button variant="ghost" accessibilityLabel="Cancel export" onPress={() => setConfirming(false)}>Cancel</Button>
            <Button variant="default" accessibilityLabel="Confirm shared export" onPress={() => void exportSharedNotes()}>Export JSON</Button>
          </View>
        </> : <Button variant="secondary" disabled={busy} loading={phase === "exporting"}
          onPress={() => { setExportError(false); setConfirming(true); }}>Export shared notes</Button>}
      </View> : null}
      {!confirming && hits && !hits.length ? <Text accessibilityLiveRegion="polite" style={styles.note}>No shared notes matched.</Text> : null}
      {!confirming && hits?.map(hit => <View key={hit.id} style={styles.hit}>
        <Text accessibilityRole="header" style={styles.heading}>{hit.title}</Text>
        <Text selectable style={styles.note}>{hit.excerpt}</Text>
      </View>)}
    </> : null}
    <Button variant="secondary" disabled={phase === "checking" || phase === "searching"} loading={phase === "checking"} onPress={() => void read(false)}>Refresh memory access</Button>
  </View>;
}

const styles = StyleSheet.create(theme => ({
  section: { width: "100%", gap: theme.spacing[3] },
  header: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: theme.spacing[2] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  input: { minHeight: 44, borderWidth: 1, borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.md, color: theme.colors.foreground, paddingHorizontal: theme.spacing[3] },
  export: { gap: theme.spacing[2] },
  hit: { paddingVertical: theme.spacing[2], gap: theme.spacing[1], borderTopWidth: 1, borderColor: theme.colors.border },
}));
