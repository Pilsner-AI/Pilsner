import type { DaemonClient } from "@getpaseo/client";
import type { CapabilityPackageSigner } from "@getpaseo/protocol/capability-package";
import { useEffect, useState } from "react";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";

type Props = {
  client: DaemonClient;
  workspaceId: string;
  available: boolean;
  onChange: () => void;
};

export function CapabilityPackageSigners({ client, workspaceId, available, onChange }: Props) {
  const [scope, setScope] = useState<"workspace" | "organization">("workspace");
  const scopeId = scope === "workspace" ? workspaceId : undefined;
  const [signers, setSigners] = useState<CapabilityPackageSigner[]>([]);
  const [signer, setSigner] = useState("");
  const [publicKey, setPublicKey] = useState("");
  const [revoke, setRevoke] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    setSigners([]);
    setRevoke(null);
    setSigner("");
    setPublicKey("");
    setError(null);
    setPending(true);
    void client.capabilityPackageSigners({ action: "list" }, scopeId)
      .then((result) => { if (current) setSigners(result.signers); })
      .catch((caught: unknown) => {
        if (current) setError(caught instanceof Error ? caught.message : "Could not list signer keys");
      })
      .finally(() => { if (current) setPending(false); });
    return () => { current = false; };
  }, [client, scopeId]);

  async function change(action: "trust" | "revoke", key: CapabilityPackageSigner) {
    setPending(true);
    setError(null);
    try {
      const result = await client.capabilityPackageSigners({ action, ...key }, scopeId);
      setSigners(result.signers);
      setRevoke(null);
      setSigner("");
      setPublicKey("");
      onChange();
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : "Could not update signer trust");
    } finally {
      setPending(false);
    }
  }

  const disabled = !available || pending;
  const valid = /^[A-Za-z0-9._-]{1,128}$/.test(signer.trim()) && /^[a-f0-9]{64}$/.test(publicKey.trim());
  return (
    <View style={styles.group}>
      <Text style={styles.title}>Trusted signer keys</Text>
      <Text style={styles.copy}>Use an Ed25519 public key you obtained independently from the publisher.</Text>
      <View style={styles.actions}>
        <Pressable accessibilityRole="button" accessibilityState={{ selected: scope === "workspace" }} disabled={disabled} onPress={() => setScope("workspace")} style={[styles.button, scope === "workspace" && styles.selected]}>
          <Text style={styles.label}>Workspace signers</Text>
        </Pressable>
        <Pressable accessibilityRole="button" accessibilityState={{ selected: scope === "organization" }} disabled={disabled} onPress={() => setScope("organization")} style={[styles.button, scope === "organization" && styles.selected]}>
          <Text style={styles.label}>Organization signers</Text>
        </Pressable>
      </View>
      {error && <Text style={styles.error}>{error}</Text>}
      {signers.map((key) => (
        <View key={key.signer} style={styles.group}>
          <Text style={styles.label}>{key.signer}</Text>
          <Text selectable style={styles.copy}>{key.publicKey}</Text>
          {revoke === key.signer ? (
            <>
              <Text style={styles.copy}>Revoking this key disables its signed packages in this scope.</Text>
              <View style={styles.actions}>
                <Pressable accessibilityRole="button" accessibilityLabel={"Confirm revoke " + key.signer} disabled={disabled} onPress={() => void change("revoke", key)} style={styles.button}>
                  <Text style={styles.label}>Confirm revoke</Text>
                </Pressable>
                <Pressable accessibilityRole="button" disabled={disabled} onPress={() => setRevoke(null)} style={styles.button}>
                  <Text style={styles.label}>Cancel</Text>
                </Pressable>
              </View>
            </>
          ) : (
            <Pressable accessibilityRole="button" accessibilityLabel={"Revoke signer " + key.signer} disabled={disabled} onPress={() => setRevoke(key.signer)} style={styles.button}>
              <Text style={styles.label}>Revoke</Text>
            </Pressable>
          )}
        </View>
      ))}
      <TextInput value={signer} onChangeText={setSigner} autoCapitalize="none" autoCorrect={false} maxLength={128} placeholder="Signer ID" placeholderTextColor="#8f9baa" accessibilityLabel="Signer ID" style={styles.input} />
      <TextInput value={publicKey} onChangeText={setPublicKey} autoCapitalize="none" autoCorrect={false} maxLength={64} placeholder="64-character lowercase hex public key" placeholderTextColor="#8f9baa" accessibilityLabel="Signer public key" style={styles.input} />
      <Pressable accessibilityRole="button" disabled={disabled || !valid} onPress={() => void change("trust", { signer: signer.trim(), publicKey: publicKey.trim() })} style={styles.button}>
        <Text style={styles.label}>Trust key for {scope}</Text>
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create({
  group: { padding: 12, borderRadius: 10, backgroundColor: "#1e2631", gap: 8 },
  title: { color: "#f7f8fa", fontWeight: "700", fontSize: 15 },
  copy: { color: "#aab5c2", fontSize: 13 },
  error: { color: "#ff9f9f", fontSize: 13 },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  button: { alignSelf: "flex-start", backgroundColor: "#303946", borderRadius: 8, padding: 10 },
  selected: { backgroundColor: "#655021" },
  label: { color: "#f7f8fa", fontWeight: "700" },
  input: { padding: 10, borderWidth: 1, borderColor: "#465365", borderRadius: 8, color: "#f7f8fa" },
});
