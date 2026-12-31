import type { DaemonClient } from "@getpaseo/client";
import type {
  CapabilityPackageLock,
  CapabilityPackageManifest,
} from "@getpaseo/protocol/capability-package";
import { useState } from "react";
import { CheckboxRow } from "./ui/checkbox";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";

export function CapabilityPythonPanel({
  client,
  workspaceId,
  connected,
  packages,
  lock,
  onApproval,
}: {
  client: DaemonClient | null;
  workspaceId: string;
  connected: boolean;
  packages: CapabilityPackageManifest[];
  lock: CapabilityPackageLock | null;
  onApproval: () => void;
}) {
  const [id, setId] = useState("python-");
  const [version, setVersion] = useState("1.0.0");
  const [source, setSource] = useState("");
  const [review, setReview] = useState(false);
  const [input, setInput] = useState("");
  const [result, setResult] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const enabled = packages.filter(
    (item) =>
      item.enabled &&
      item.workspaceId === workspaceId &&
      item.id.startsWith("python-") &&
      item.capabilities.length === 1 &&
      item.capabilities[0] === "worker:python" &&
      item.digest.startsWith("sha256:") &&
      lock?.workspaceId === workspaceId &&
      lock.packages.some(
        (entry) =>
          entry.packageId === item.id &&
          entry.version === item.version &&
          entry.digest === item.digest &&
          entry.scope === "workspace" &&
          entry.workspaceId === workspaceId
      )
  );
  const valid =
    /^python-[a-z0-9-]{1,121}$/.test(id) &&
    /^[A-Za-z0-9.+-]{1,64}$/.test(version);
  const available = !!client && connected && !busy;

  async function approve() {
    if (!client || !available || !valid || !source.trim() || !review) return;
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      await client.runPythonPackage({
        workspaceId,
        packageId: id,
        version,
        operation: { action: "approve", source },
      });
      setReview(false);
      setSource("");
      onApproval();
    } catch (caught) {
      setError(
        caught instanceof Error
          ? caught.message
          : "Could not approve this package."
      );
    } finally {
      setBusy(false);
    }
  }

  async function run(pkg: CapabilityPackageManifest) {
    if (!client || !available) return;
    setBusy(true);
    setError(null);
    setResult(null);
    try {
      const response = await client.runPythonPackage({
        workspaceId,
        packageId: pkg.id,
        version: pkg.version,
        operation: { action: "run", digest: pkg.digest, input },
      });
      setResult(response.resultJson);
    } catch (caught) {
      setError(
        caught instanceof Error ? caught.message : "Could not run this package."
      );
    } finally {
      setBusy(false);
    }
  }

  return (
    <View style={styles.panel}>
      <Text style={styles.title}>Sandboxed Python packages</Text>
      <Text style={styles.copy}>
        The local host owner can approve one reviewed source file per version.
        Workers on supported Linux hosts can read only the submitted text in
        input.txt and must print one JSON value. Keep secrets out of source and
        input.
      </Text>
      <TextInput
        accessibilityLabel="Python package ID"
        value={id}
        onChangeText={(value) => {
          setId(value);
          setReview(false);
        }}
        style={styles.field}
        autoCapitalize="none"
        maxLength={128}
        editable={!busy}
      />
      <TextInput
        accessibilityLabel="Python package version"
        value={version}
        onChangeText={(value) => {
          setVersion(value);
          setReview(false);
        }}
        style={styles.field}
        autoCapitalize="none"
        maxLength={64}
        editable={!busy}
      />
      <TextInput
        accessibilityLabel="Python source"
        placeholder="Paste the complete Python source to review"
        placeholderTextColor="#8f9baa"
        value={source}
        onChangeText={(value) => {
          setSource(value);
          setReview(false);
        }}
        style={[styles.field, styles.source]}
        multiline
        autoCapitalize="none"
        autoCorrect={false}
        maxLength={65536}
        editable={!busy}
      />
      <CheckboxRow
        checked={review}
        onToggle={() => setReview(!review)}
        accessibilityLabel="I reviewed this exact source and trust it to run"
        disabled={!available || !source.trim()}
        style={styles.confirm}
      >
        <Text style={[styles.copy, { flex: 1 }]}>
          I reviewed this exact source and trust it to run.
        </Text>
      </CheckboxRow>
      <Pressable
        accessibilityRole="button"
        disabled={!available || !valid || !source.trim() || !review}
        onPress={() => void approve()}
        style={styles.button}
      >
        <Text style={styles.buttonText}>Approve and lock version</Text>
      </Pressable>
      {enabled.length > 0 && (
        <>
          <TextInput
            accessibilityLabel="Python worker input"
            placeholder="Text to expose to the worker"
            placeholderTextColor="#8f9baa"
            value={input}
            onChangeText={(value) => {
              setInput(value);
              setResult(null);
            }}
            style={[styles.field, styles.source]}
            multiline
            autoCapitalize="none"
            maxLength={65536}
            editable={!busy}
          />
          {enabled.map((pkg) => (
            <Pressable
              key={pkg.id + "@" + pkg.version}
              accessibilityRole="button"
              disabled={!available}
              onPress={() => void run(pkg)}
              style={styles.button}
            >
              <Text style={styles.buttonText}>
                Run {pkg.id} v{pkg.version}
              </Text>
            </Pressable>
          ))}
        </>
      )}
      {busy && <Text style={styles.copy}>Working...</Text>}
      {error && (
        <Text accessibilityRole="alert" style={styles.error}>
          {error}
        </Text>
      )}
      {result !== null && (
        <Text
          selectable
          accessibilityLabel="Python worker result"
          style={[styles.field, styles.result]}
        >
          {result}
        </Text>
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  confirm: {
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
    minHeight: 44,
  },
  panel: { backgroundColor: "#1e2631", padding: 16, gap: 8, borderRadius: 8 },
  title: { color: "#f7f8fa", fontWeight: "700", fontSize: 15 },
  copy: { color: "#b8c2d0", lineHeight: 19 },
  field: {
    borderWidth: 1,
    borderColor: "#465365",
    borderRadius: 8,
    padding: 10,
    color: "#f7f8fa",
  },
  source: { minHeight: 88, textAlignVertical: "top" },
  result: { minHeight: 36 },
  button: {
    backgroundColor: "#f1b24a",
    padding: 9,
    borderRadius: 7,
    alignSelf: "flex-start",
  },
  buttonText: { color: "#231b0e", fontWeight: "700" },
  error: { color: "#ff9f9f" },
});
