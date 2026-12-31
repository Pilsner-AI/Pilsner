import { CapabilityPythonPanel } from "./capability-python-panel";
import { CapabilityPackageSigners } from "./capability-package-signers";
import { PairedPackageInventory } from "./paired-package-inventory";
import type { DaemonClient } from "@getpaseo/client";
import {
  SignedCapabilityPackageImportSchema,
  type CapabilityPackageLock,
  type CapabilityPackageManifest,
  type InstalledCapabilityPackage,
} from "@getpaseo/protocol/capability-package";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ActivityIndicator,
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";

type Props = {
  client: DaemonClient | null;
  workspaceId: string;
  connected: boolean;
  visible: boolean;
  onClose: () => void;
};
function packageKey(pkg: CapabilityPackageManifest): string {
  return `${pkg.id}@${pkg.version}@${pkg.scope}:${pkg.workspaceId ?? ""}`;
}
export function CapabilityPackagesPanel(props: Props) {
  if (!props.visible) return null;
  const server = props.client?.getLastServerInfoMessage?.();
  if (props.client && props.connected && server?.pairedPackageInventory === 1) {
    return <Modal visible transparent animationType="fade" onRequestClose={props.onClose}>
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal>
          <View style={styles.header}>
            <View style={styles.headerCopy}>
              <Text style={styles.eyebrow}>CAPABILITIES</Text>
              <Text accessibilityRole="header" style={styles.title}>Paired workspace</Text>
              <Text style={styles.subtitle}>Review which package versions are installed and pinned on this host.</Text>
            </View>
            <Pressable onPress={props.onClose} style={styles.close} accessibilityRole="button"
              accessibilityLabel="Close capability packages"><Text style={styles.closeText}>×</Text></Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.content}>
            <PairedPackageInventory key={JSON.stringify([server.serverId, props.workspaceId])}
              client={props.client} workspaceId={props.workspaceId} />
          </ScrollView>
        </View>
      </View>
    </Modal>;
  }
  return <PackageCatalog key={JSON.stringify([props.workspaceId, props.connected])} {...props} />;
}

function PackageCatalog({
  client,
  workspaceId,
  connected,
  visible,
  onClose,
}: Props) {
  const [packages, setPackages] = useState<InstalledCapabilityPackage[]>([]);
  const [lock, setLock] = useState<CapabilityPackageLock | null>(null);
  const [id, setId] = useState("");
  const [version, setVersion] = useState("1.0.0");
  const [capabilities, setCapabilities] = useState("filesystem:read");
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [changing, setChanging] = useState(false);
  const [restore, setRestore] = useState<string | null>(null);
  const [canManageSigners, setCanManageSigners] = useState(false);
  const [signedJson, setSignedJson] = useState("");
  const [review, setReview] = useState<CapabilityPackageManifest | null>(null);
  const [approvedClient, setApprovedClient] = useState<DaemonClient | null>(null);
  const [catalogError, setCatalogError] = useState<string | null>(null);
  const generation = useRef(0);
  const lifetime = useRef(0);
  const ready = !!client && connected && approvedClient === client;
  const available = ready && !loading && !changing;

  useLayoutEffect(() => {
    setApprovedClient(null);
    setPackages([]);
    setLock(null);
    setCanManageSigners(false);
    setChanging(false);
    setError(null);
    setCatalogError(null);
    setRestore(null);
    setSignedJson("");
    setReview(null);
    setId("");
    setVersion("1.0.0");
    setCapabilities("filesystem:read");
    return () => { generation.current += 1; lifetime.current += 1; };
  }, [client]);

  const load = useCallback(async () => {
    if (!client || !connected) return;
    const request = ++generation.current;
    setLoading(true);
    setCatalogError(null);
    setError(null);
    setRestore(null);
    try {
      const [listed, pinned] = await Promise.all([
        client.listCapabilityPackages(false, undefined, workspaceId),
        client.getCapabilityPackageLock(workspaceId),
      ]);
      if (request !== generation.current) return;
      if ((pinned.lock && pinned.lock.workspaceId !== workspaceId) ||
          listed.packages.some(pkg => pkg.scope === "workspace" && pkg.workspaceId !== workspaceId)) {
        throw new Error("Package catalog scope did not match this workspace.");
      }
      setPackages(listed.packages);
      setLock(pinned.lock);
      setCanManageSigners(listed.canManageSigners === true);
      setApprovedClient(client);
    } catch (caught) {
      if (request !== generation.current) return;
      setApprovedClient(null);
      setPackages([]);
      setLock(null);
      setCanManageSigners(false);
      setReview(null);
      setSignedJson("");
      setId("");
      setVersion("1.0.0");
      setCapabilities("filesystem:read");
      setCatalogError(caught instanceof Error && caught.message === "collaboration requires an authenticated subject"
        ? "A host password does not grant access to trusted packages. Open this workspace on the host to manage packages."
        : "Could not load trusted packages. Refresh to check access and try again.");
    } finally {
      if (request === generation.current) setLoading(false);
    }
  }, [client, connected, workspaceId]);
  useEffect(() => {
    void load();
  }, [load]);
  const install = useCallback(async () => {
    if (!client || !available || !id.trim()) return;
    const current = lifetime.current;
    setChanging(true);
    setError(null);
    try {
      await client.installCapabilityPackage({
        id: id.trim(),
        version,
        description: "Workspace capability package",
        trust: "explicit",
        scope: "workspace",
        workspaceId,
        capabilities: capabilities
          .split(",")
          .map((item) => item.trim())
          .filter(Boolean),
        digest: `manual:${id.trim()}:${version}`,
        enabled: true,
        installedAt: new Date().toISOString(),
      });
      if (current !== lifetime.current) return;
      setId("");
      await load();
    } catch (caught) {
      if (current !== lifetime.current) return;
      setError(
        caught instanceof Error ? caught.message : "Could not install package"
      );
    } finally {
      if (current === lifetime.current) setChanging(false);
    }
  }, [available, capabilities, client, id, load, version, workspaceId]);

  function reviewSignedManifest() {
    setError(null);
    setReview(null);
    try {
      const parsed = SignedCapabilityPackageImportSchema.parse(JSON.parse(signedJson));
      if (
        (parsed.scope === "workspace" && parsed.workspaceId !== workspaceId) ||
        (parsed.scope === "organization" && (!canManageSigners || parsed.workspaceId != null))
      ) {
        setError("This signed manifest does not belong to an installable scope here.");
        return;
      }
      setReview(parsed);
    } catch {
      setError("Paste a signed manifest with its signer ID and signature. Add signer keys separately.");
    }
  }

  async function installSignedManifest() {
    if (!client || !available || !review) return;
    const current = lifetime.current;
    setChanging(true);
    setError(null);
    try {
      await client.installCapabilityPackage(review);
      if (current !== lifetime.current) return;
      setSignedJson("");
      setReview(null);
      await load();
    } catch (caught) {
      if (current !== lifetime.current) return;
      setError(caught instanceof Error ? caught.message : "Could not install signed package");
    } finally {
      if (current === lifetime.current) setChanging(false);
    }
  }

  async function change(pkg: CapabilityPackageManifest, rollback: boolean) {
    if (
      !client ||
      !available ||
      (pkg.scope === "workspace" ? pkg.workspaceId !== workspaceId : !canManageSigners || rollback)
    )
      return;
    const current = lifetime.current;
    setChanging(true);
    setError(null);
    try {
      const identity = { id: pkg.id, version: pkg.version, workspaceId: pkg.scope === "workspace" ? workspaceId : undefined };
      if (rollback) {
        await client.rollbackCapabilityPackage(identity);
      } else {
        await client.setCapabilityPackageEnabled({
          ...identity,
          enabled: !pkg.enabled,
        });
      }
      if (current === lifetime.current) await load();
    } catch (caught) {
      if (current !== lifetime.current) return;
      setError(
        caught instanceof Error ? caught.message : "Could not update package"
      );
    } finally {
      if (current === lifetime.current) setChanging(false);
    }
  }

  return (
    <Modal
      visible={visible}
      transparent
      animationType="fade"
      onRequestClose={onClose}
    >
      <View style={styles.backdrop}>
        <View style={styles.panel} accessibilityViewIsModal>
          <View style={styles.header}>
            <View style={styles.headerCopy}>
              <Text style={styles.eyebrow}>CAPABILITIES</Text>
              <Text accessibilityRole="header" style={styles.title}>Trusted packages</Text>
              <Text style={styles.subtitle}>
                Review declared capabilities before enabling a workspace
                extension.
              </Text>
            </View>
            <Pressable
              onPress={onClose}
              style={styles.close}
              accessibilityRole="button"
              accessibilityLabel="Close capability packages"
            >
              <Text style={styles.closeText}>×</Text>
            </Pressable>
          </View>
          <ScrollView contentContainerStyle={styles.content} keyboardShouldPersistTaps="handled">
            {!connected || !client ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
              Reconnect to view trusted packages.
            </Text> : null}
            {catalogError ? <Text accessibilityRole="alert" style={styles.error}>{catalogError}</Text> : null}
            {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
            {loading ? <ActivityIndicator accessibilityLabel="Loading trusted packages" color="#f1b24a" /> : null}
            {client && connected ? <Pressable accessibilityRole="button"
              accessibilityState={{ disabled: loading || changing }} disabled={loading || changing}
              onPress={() => void load()} style={styles.button}>
              <Text style={styles.buttonText}>Refresh packages</Text>
            </Pressable> : null}
            {ready ? <>
              {!packages.length ? <Text accessibilityLiveRegion="polite" style={styles.hint}>
                No packages are installed for this workspace.
              </Text> : null}
              {packages.length > 0 && (
                <Text accessibilityRole="header" style={styles.section}>Installed versions</Text>
              )}
              {lock && (
                <Text style={styles.hint}>
                  Workspace lock revision {lock.revision}
                </Text>
              )}
              {packages.map((pkg) => {
                const key = packageKey(pkg);
                const title = pkg.id + " v" + pkg.version;
                const local =
                  pkg.scope === "workspace" && pkg.workspaceId === workspaceId;
                const pin = lock?.packages.find(
                  (entry) =>
                    entry.packageId === pkg.id &&
                    entry.scope === pkg.scope &&
                    entry.workspaceId === pkg.workspaceId
                );
                const pinned =
                  pin?.version === pkg.version && pin.digest === pkg.digest;
                const alternate = local && !!pin && !pinned;
                const action = pkg.enabled ? "Disable" : "Enable";
                const verified = pkg.signatureStatus === "verified";
                const unverified = pkg.trust === "signed" && !verified;
                const trust = pkg.trust === "explicit" ? "Explicit approval" : verified ? "Verified signature" : "Unverified signature";
                return (
                  <View key={key} style={styles.row}>
                    <Text accessibilityRole="header" style={styles.name}>{title}</Text>
                    <Text style={styles.hint}>
                      {pkg.capabilities.join(" · ")} · {trust} · {pkg.scope}
                    </Text>
                    <Text style={styles.version}>
                      {pkg.enabled && !unverified ? "Enabled" : "Disabled"}
                      {pinned ? (!pkg.enabled || unverified ? " · Inactive lock" : " · Locked") : ""}
                    </Text>
                    {pkg.digest.startsWith("sha256:") && (
                      <Text selectable style={styles.hash}>
                        {pkg.digest}
                      </Text>
                    )}
                    {(local || (pkg.scope === "organization" && canManageSigners)) && !unverified &&
                      (alternate ? (
                        restore === key ? (
                          <>
                            <Text style={styles.hint}>
                              Restoring v{pkg.version} will disable other versions
                              of {pkg.id} in this workspace and replace its
                              current lock.
                            </Text>
                            <View style={styles.actions}>
                              <Pressable
                                accessibilityRole="button"
                                accessibilityLabel={"Confirm restore " + title}
                                disabled={!available}
                                onPress={() => void change(pkg, true)}
                                style={styles.primary}
                              >
                                <Text style={styles.primaryText}>
                                  Confirm restore
                                </Text>
                              </Pressable>
                              <Pressable
                                accessibilityRole="button"
                                disabled={changing}
                                onPress={() => setRestore(null)}
                                style={styles.button}
                              >
                                <Text style={styles.buttonText}>Cancel</Text>
                              </Pressable>
                            </View>
                          </>
                        ) : (
                          <Pressable
                            accessibilityRole="button"
                            accessibilityLabel={"Restore " + title}
                            disabled={!available}
                            onPress={() => setRestore(key)}
                            style={styles.button}
                          >
                            <Text style={styles.buttonText}>
                              Restore this version
                            </Text>
                          </Pressable>
                        )
                      ) : (
                        <Pressable
                          accessibilityRole="button"
                          accessibilityLabel={action + " " + title}
                          disabled={!available}
                          onPress={() => void change(pkg, false)}
                          style={[styles.button, !pkg.enabled && styles.enabled]}
                        >
                          <Text style={styles.buttonText}>{action}</Text>
                        </Pressable>
                      ))}
                  </View>
                );
              })}
              {client && canManageSigners && (
                <CapabilityPackageSigners
                  client={client}
                  workspaceId={workspaceId}
                  available={available}
                  onChange={() => void load()}
                />
              )}
              <View style={styles.builder}>
                <Text style={styles.section}>Install a signed manifest</Text>
                <TextInput
                  multiline
                  maxLength={32768}
                  value={signedJson}
                  onChangeText={(value) => { setSignedJson(value); setReview(null); }}
                  autoCapitalize="none"
                  autoCorrect={false}
                  style={styles.input}
                  accessibilityLabel="Signed manifest JSON"
                  placeholder="Paste signed manifest JSON"
                  placeholderTextColor="#748091"
                />
                {review ? (
                  <>
                    <Text style={styles.hint}>
                      {review.id} v{review.version} · {review.scope} · signer {review.signer}
                    </Text>
                    <Text style={styles.hint}>{review.capabilities.join(" · ")}</Text>
                    <Text selectable style={styles.hash}>{review.digest}</Text>
                    <Pressable accessibilityRole="button" disabled={!available} onPress={() => void installSignedManifest()} style={styles.primary}>
                      <Text style={styles.primaryText}>Verify and install</Text>
                    </Pressable>
                  </>
                ) : (
                  <Pressable accessibilityRole="button" disabled={!available || !signedJson.trim()} onPress={reviewSignedManifest} style={styles.button}>
                    <Text style={styles.buttonText}>Review signed manifest</Text>
                  </Pressable>
                )}
              </View>
              <View style={styles.builder}>
                <Text style={styles.section}>Install a manifest</Text>
                <TextInput
                  value={id}
                  onChangeText={setId}
                  style={styles.input}
                  placeholder="package-id"
                  placeholderTextColor="#748091"
                  accessibilityLabel="Package ID"
                />
                <TextInput
                  value={version}
                  onChangeText={setVersion}
                  style={styles.input}
                  placeholder="Version"
                  placeholderTextColor="#748091"
                  accessibilityLabel="Package version"
                />
                <TextInput
                  value={capabilities}
                  onChangeText={setCapabilities}
                  style={styles.input}
                  placeholder="filesystem:read, terminal:run"
                  placeholderTextColor="#748091"
                  accessibilityLabel="Declared capabilities"
                />
                <Pressable
                  accessibilityRole="button"
                  disabled={!available || !id.trim()}
                  onPress={() => void install()}
                  style={styles.primary}
                >
                  <Text style={styles.primaryText}>
                    Install explicit manifest
                  </Text>
                </Pressable>
              </View>
              <CapabilityPythonPanel
                key={workspaceId}
                client={client}
                workspaceId={workspaceId}
                connected={available}
                packages={packages}
                lock={lock}
                onApproval={() => void load()}
              />
            </> : null}
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}
const styles = StyleSheet.create({
  backdrop: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    padding: 24,
    backgroundColor: "rgba(8,12,18,.68)",
  },
  panel: {
    width: "100%",
    maxWidth: 760,
    maxHeight: "94%",
    borderRadius: 18,
    backgroundColor: "#161b22",
    borderWidth: 1,
    borderColor: "#303946",
    overflow: "hidden",
  },
  header: {
    flexDirection: "row",
    justifyContent: "space-between",
    padding: 24,
    borderBottomWidth: 1,
    borderBottomColor: "#2a323e",
  },
  eyebrow: {
    color: "#f1b24a",
    fontSize: 11,
    fontWeight: "800",
    letterSpacing: 1.6,
  },
  title: { color: "#f7f8fa", fontSize: 21, fontWeight: "700", marginTop: 5 },
  subtitle: { color: "#8f9baa", fontSize: 13, marginTop: 5, maxWidth: 520 },
  close: {
    width: 44,
    height: 44,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: 17,
    backgroundColor: "#222a35",
  },
  closeText: { color: "#dce3eb", fontSize: 24 },
  content: { padding: 24, gap: 12 },
  error: {
    color: "#ff9f9f",
    backgroundColor: "#3a1e24",
    borderRadius: 10,
    padding: 12,
  },
  builder: {
    padding: 16,
    borderRadius: 14,
    backgroundColor: "#1e2631",
    gap: 8,
  },
  section: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" },
  input: {
    padding: 11,
    borderRadius: 9,
    borderWidth: 1,
    borderColor: "#465365",
    color: "#f7f8fa",
  },
  primary: {
    paddingVertical: 12,
    paddingHorizontal: 12,
    borderRadius: 10,
    backgroundColor: "#f1b24a",
    alignItems: "center",
  },
  primaryText: { color: "#231b0e", fontWeight: "800" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  hash: { color: "#abb6c4", fontSize: 12, lineHeight: 18 },
  row: {
    alignItems: "stretch",
    gap: 10,
    padding: 13,
    borderRadius: 10,
    backgroundColor: "#1b222c",
  },
  headerCopy: { flex: 1, minWidth: 0, paddingRight: 8 },
  name: { color: "#f7f8fa", fontSize: 14, fontWeight: "700" },
  version: { color: "#ffd27e", fontWeight: "500" },
  hint: { color: "#8f9baa", fontSize: 12, marginTop: 5 },
  button: {
    alignSelf: "flex-start",
    paddingHorizontal: 13,
    paddingVertical: 12,
    borderRadius: 8,
    backgroundColor: "#4a2429",
  },
  enabled: { backgroundColor: "#21644b" },
  buttonText: { color: "#dce3eb", fontSize: 12, fontWeight: "700" },
});
