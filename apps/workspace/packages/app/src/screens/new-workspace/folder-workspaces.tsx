import { randomUUID } from "expo-crypto";
import { useEffect, useRef, useState } from "react";
import { Keyboard, KeyboardAvoidingView, Modal, ScrollView, TextInput, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type {
  FolderWorkspace,
  FolderWorkspaceOperation,
  FolderWorkspaceResult,
} from "@getpaseo/protocol/messages";
import { AppearanceText as Text } from "@/appearance/text";
import { Button } from "@/components/ui/button";

type Request = (operation: FolderWorkspaceOperation, signal?: AbortSignal) => Promise<FolderWorkspaceResult>;
type Entries = Extract<FolderWorkspaceResult, { kind: "files" }>;

export function FolderWorkspacePicker({ request, close }: { request: Request; close: () => void }) {
  const { t } = useTranslation();
  const [active, setActive] = useState<FolderWorkspace[]>([]);
  const [archived, setArchived] = useState<FolderWorkspace[]>([]);
  const [selected, setSelected] = useState<FolderWorkspace | null>(null);
  const [cwd, setCwd] = useState("");
  const [title, setTitle] = useState("");
  const [files, setFiles] = useState<Entries | null>(null);
  const [preview, setPreview] = useState<{ path: string; text: string | null } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<"error" | "registered" | "archivedError" | null>(null);
  const drafts = useRef(new Map<string, string>());
  const pending = useRef<AbortController | null>(null);
  const create = useRef<{ cwd: string; key: string } | null>(null);

  async function refresh(signal: AbortSignal) {
    const [opened, retired] = await Promise.all([
      request({ kind: "list", archived: false }, signal),
      request({ kind: "list", archived: true }, signal),
    ]);
    if (signal.aborted) return;
    if (opened.kind === "list") setActive(opened.workspaces);
    if (retired.kind === "list") setArchived(retired.workspaces);
  }

  async function run(work: (signal: AbortSignal) => Promise<void>) {
    if (pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError(null);
    try {
      await work(controller.signal);
    } catch (failure) {
      if (!controller.signal.aborted) {
        const message = failure instanceof Error ? failure.message : "";
        setError(message.includes("overlaps a registered") ? "registered"
          : message.includes("is archived") ? "archivedError" : "error");
      }
    } finally {
      if (pending.current === controller) {
        pending.current = null;
        if (!controller.signal.aborted) setBusy(false);
      }
    }
  }

  useEffect(() => {
    void run(refresh);
    return () => {
      pending.current?.abort();
      pending.current = null;
    };
  }, [request]);

  async function view(workspace: FolderWorkspace, path: string, signal: AbortSignal) {
    const result = await request({ kind: "files", workspaceId: workspace.id, path }, signal);
    if (result.kind !== "files" || signal.aborted) return;
    setSelected(workspace);
    setTitle(drafts.current.get(workspace.id) ?? workspace.name);
    setFiles(result);
    setPreview(null);
  }

  function openFolder() {
    const path = cwd.trim();
    if (!path || path.length > 8192) return;
    Keyboard.dismiss();
    const existing = active.find((workspace) => workspace.cwd === path);
    if (existing) return void run((signal) => view(existing, ".", signal));
    if (archived.some((workspace) => workspace.cwd === path)) {
      setError("archivedError");
      return;
    }
    if (create.current?.cwd !== path) create.current = { cwd: path, key: randomUUID() };
    const { key } = create.current;
    void run(async (signal) => {
      const result = await request({ kind: "create", cwd: path, key }, signal);
      if (result.kind !== "workspace" || signal.aborted) return;
      create.current = null;
      setCwd("");
      await refresh(signal);
      await view(result.workspace, ".", signal);
    });
  }

  function change(workspace: FolderWorkspace, kind: "archive" | "restore" | "rename") {
    Keyboard.dismiss();
    void run(async (signal) => {
      const operation: FolderWorkspaceOperation = kind === "rename"
        ? { kind, workspaceId: workspace.id, title: title.trim() }
        : { kind, workspaceId: workspace.id };
      const result = await request(operation, signal);
      if (result.kind !== "workspace" || signal.aborted) return;
      if (kind === "archive") {
        drafts.current.delete(workspace.id);
        setSelected(null);
      } else if (kind === "rename") {
        drafts.current.delete(workspace.id);
        setSelected(result.workspace);
        setTitle(result.workspace.name);
      }
      await refresh(signal);
      if (kind === "restore") await view(result.workspace, ".", signal);
    });
  }

  const openEntry = (entry: Entries["entries"][number]) => {
    if (!selected || !files) return;
    const path = files.path === "." ? entry.name : `${files.path}/${entry.name}`;
    if (entry.kind === "directory") return void run((signal) => view(selected, path, signal));
    if (entry.kind !== "file") return;
    void run(async (signal) => {
      const result = await request({ kind: "read", workspaceId: selected.id, path }, signal);
      if (result.kind === "read" && !signal.aborted) setPreview(result);
    });
  };

  return (
    <Modal visible animationType="fade" transparent onRequestClose={close}>
      <KeyboardAvoidingView behavior="padding" style={styles.overlay}>
        <View accessibilityViewIsModal style={styles.panel} testID="folder-workspace-picker">
          <View style={styles.row}>
            <Text style={styles.heading}>{t("folderWorkspaces.heading")}</Text>
            <Button variant="ghost" onPress={close}>{t("folderWorkspaces.close")}</Button>
          </View>
          {error ? <Text accessibilityRole="alert" style={styles.text}>{t(`folderWorkspaces.${error}`)}</Text> : null}
          <ScrollView keyboardShouldPersistTaps="handled" keyboardDismissMode="on-drag">
            {selected && files ? (
              <View style={styles.section}>
                <View style={styles.row}>
                  <Button variant="outline" disabled={busy} onPress={() => setSelected(null)}>{t("folderWorkspaces.all")}</Button>
                  <Button variant="outline" disabled={busy} onPress={() => change(selected, "archive")}>{t("folderWorkspaces.archive")}</Button>
                </View>
                <Text style={styles.text} selectable>{selected.cwd}</Text>
                <TextInput style={styles.input} accessibilityLabel={t("folderWorkspaces.name")} value={title}
                  onChangeText={(text) => { drafts.current.set(selected.id, text); setTitle(text); }}
                  maxLength={256} editable={!busy} />
                <Button disabled={busy || !title.trim()} onPress={() => change(selected, "rename")}>{t("folderWorkspaces.rename")}</Button>
                <Text style={styles.text}>{files.path === "." ? t("folderWorkspaces.files") : files.path}</Text>
                {files.path !== "." ? (
                  <Button variant="ghost" disabled={busy} onPress={() => void run((signal) =>
                    view(selected, files.path.split("/").slice(0, -1).join("/") || ".", signal))}>{t("folderWorkspaces.up")}</Button>
                ) : null}
                {files.entries.map((entry) => (
                  <Button key={entry.name} variant="ghost" disabled={busy || !["directory", "file"].includes(entry.kind)}
                    onPress={() => openEntry(entry)}>{entry.kind === "directory" ? `${entry.name}/` : entry.name}</Button>
                ))}
                {files.truncated ? <Text style={styles.text}>{t("folderWorkspaces.truncated")}</Text> : null}
                {preview ? (
                  <View style={styles.section}>
                    <Text style={styles.heading}>{preview.path}</Text>
                    <Text selectable style={styles.preview}>{preview.text ?? t("folderWorkspaces.noPreview")}</Text>
                  </View>
                ) : null}
              </View>
            ) : (
              <View style={styles.section}>
                <Text style={styles.text}>{t("folderWorkspaces.description")}</Text>
                <TextInput style={styles.input} accessibilityLabel={t("folderWorkspaces.path")} placeholder="/path/to/folder"
                  value={cwd} onChangeText={setCwd} autoCapitalize="none" autoCorrect={false} editable={!busy} />
                <Button disabled={busy || !cwd.trim()} onPress={openFolder}>{t("folderWorkspaces.open")}</Button>
                {active.map((workspace) => (
                  <View key={workspace.id}>
                    <Button variant="outline" disabled={busy} accessibilityLabel={`${workspace.name}, ${workspace.cwd}`}
                      onPress={() => void run((signal) => view(workspace, ".", signal))}>{workspace.name}</Button>
                    <Text style={styles.text} numberOfLines={2}>{workspace.cwd}</Text>
                  </View>
                ))}
                {archived.length ? <Text style={styles.heading}>{t("folderWorkspaces.archived")}</Text> : null}
                {archived.map((workspace) => (
                  <View key={workspace.id}>
                    <Button variant="outline" disabled={busy}
                      accessibilityLabel={`${t("folderWorkspaces.restore", { name: workspace.name })}, ${workspace.cwd}`}
                      onPress={() => change(workspace, "restore")}>{t("folderWorkspaces.restore", { name: workspace.name })}</Button>
                    <Text style={styles.text} numberOfLines={2}>{workspace.cwd}</Text>
                  </View>
                ))}
              </View>
            )}
          </ScrollView>
        </View>
      </KeyboardAvoidingView>
    </Modal>
  );
}

const styles = StyleSheet.create((theme) => ({
  overlay: { flex: 1, backgroundColor: "rgba(0,0,0,0.45)", justifyContent: "center", padding: 14 },
  panel: { alignSelf: "center", width: "100%", maxWidth: 600, maxHeight: "90%", padding: 16, gap: 12,
    backgroundColor: theme.colors.surface0, borderRadius: 12 },
  row: { flexDirection: "row", alignItems: "center", justifyContent: "space-between" },
  heading: { color: theme.colors.foreground, fontWeight: "600", fontSize: 16 },
  section: { gap: 8 },
  text: { color: theme.colors.foreground },
  input: { color: theme.colors.foreground, backgroundColor: theme.colors.surface1, borderRadius: 6, padding: 10 },
  preview: { color: theme.colors.foreground, backgroundColor: theme.colors.surface1, padding: 10 },
}));
