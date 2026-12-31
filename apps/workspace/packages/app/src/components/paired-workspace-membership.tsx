import type { DaemonClient } from "@getpaseo/client";
import type {
  PairedWorkspaceDevice,
  PairedWorkspaceRole,
  PairedWorkspaceSelection,
  WorkspacePairedDevices,
} from "@getpaseo/protocol/collaboration";
import { type ReactNode, useCallback, useLayoutEffect, useRef, useState } from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";

type Review = { selection: PairedWorkspaceSelection; device: PairedWorkspaceDevice };

const ROLES = ["editor", "admin"] as const;
const roleLabel = (role: string) => role.charAt(0).toUpperCase() + role.slice(1);
const deviceReference = (device: PairedWorkspaceDevice) =>
  `Pairing ${device.id.slice(-8)} · ${new Date(device.grantedAt * 1000).toISOString().slice(0, 10)}`;

function memberLabel(device: PairedWorkspaceDevice): string {
  if (!device.membership) return "No workspace role";
  const role = roleLabel(device.membership.role);
  if (device.membership.revoked) return `${role} access revoked`;
  return device.active ? role : `${role} access expired`;
}

export function PairedWorkspaceMembership({
  client,
  workspaceId,
  onChange,
  renderOtherMembers,
}: {
  client: DaemonClient;
  workspaceId: string;
  onChange: () => void;
  renderOtherMembers: (devices: PairedWorkspaceDevice[]) => ReactNode;
}) {
  const [data, setData] = useState<WorkspacePairedDevices | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const generation = useRef(0);
  const lock = useRef(false);

  const load = useCallback(async () => {
    const request = ++generation.current;
    setData(null);
    setReview(null);
    setLoading(true);
    setError(null);
    try {
      const result = await client.listPairedWorkspaceDevices(workspaceId);
      if (request !== generation.current) return;
      if (result.workspaceId !== workspaceId || result.devices.some(device => device.membership && (
        device.membership.workspaceId !== workspaceId || device.membership.subjectKind !== "device" ||
        device.membership.subjectId !== device.id
      ))) throw new Error("Could not confirm the paired devices for this workspace.");
      setData(result);
    } catch (caught) {
      if (request === generation.current) {
        setError(caught instanceof Error ? caught.message : "Could not load paired devices.");
      }
    } finally {
      if (request === generation.current) setLoading(false);
    }
  }, [client, workspaceId]);

  useLayoutEffect(() => {
    setStatus(null);
    lock.current = false;
    setSaving(false);
    void load();
    return () => { generation.current++; };
  }, [load]);

  function choose(device: PairedWorkspaceDevice, role: PairedWorkspaceRole | null) {
    if (!data || lock.current) return;
    setError(null);
    setStatus(null);
    setReview({
      device,
      selection: {
        deviceId: device.id,
        deviceName: device.name,
        grantedAt: device.grantedAt,
        workspaceName: data.workspaceName,
        workspaceDirectory: data.workspaceDirectory,
        expectedMembershipId: device.membership?.id ?? null,
        expectedRole: device.membership?.role ?? null,
        expectedRevision: device.membership?.revision ?? null,
        active: device.active,
        role,
      },
    });
  }

  async function confirm() {
    if (!review || !data || lock.current) return;
    let request = generation.current;
    lock.current = true;
    setSaving(true);
    try {
      const result = await client.changePairedWorkspaceMembership(data.workspaceId, review.selection);
      if (request !== generation.current) return;
      const updated = result.membership;
      if (updated.workspaceId !== data.workspaceId || updated.subjectId !== review.device.id ||
          (review.selection.expectedMembershipId !== null && updated.id !== review.selection.expectedMembershipId) ||
          updated.subjectKind !== "device" || updated.revision <= (review.selection.expectedRevision ?? 0) ||
          updated.revoked !== (review.selection.role === null) ||
          (review.selection.role !== null && updated.role !== review.selection.role)) {
        throw new Error("This change could not be confirmed. Refresh paired devices before trying again.");
      }
      setStatus(result.membership.revoked ? "Workspace access revoked." : `${roleLabel(result.membership.role)} access saved.`);
      onChange();
      const reload = load();
      request = generation.current;
      await reload;
    } catch (caught) {
      if (request === generation.current) {
        setReview(null);
        setData(null);
        setError(caught instanceof Error ? caught.message : "Could not change workspace access.");
      }
    } finally {
      if (request === generation.current) {
        lock.current = false;
        setSaving(false);
      }
    }
  }

  return (<>
    {renderOtherMembers(data?.devices ?? [])}
    <View style={styles.card}>
      <Text style={styles.heading}>Paired device access</Text>
      <Text style={styles.copy}>Give a device paired with Interact a role in this workspace.</Text>
      {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
      {status ? <Text accessibilityLiveRegion="polite" style={styles.status}>{status}</Text> : null}
      {loading ? <Text style={styles.copy}>Loading paired devices…</Text> : null}
      {data && !review && data.devices.length === 0 ? (
        <Text style={styles.copy}>In Devices, choose Pair a device, then Relay and Review Interact access. Return here to assign a workspace role.</Text>
      ) : null}
      {data && !review ? data.devices.map((device) => (
        <View key={device.id} style={styles.row}>
          <Text style={styles.heading}>{device.name}</Text>
          <Text style={styles.copy}>{deviceReference(device)} · {memberLabel(device)}</Text>
          <View style={styles.actions}>
            {ROLES.filter((role) => !device.active || device.membership?.role !== role).map((role) => (
              <Pressable key={role} accessibilityRole="button" onPress={() => choose(device, role)} style={styles.button}>
                <Text style={styles.buttonText}>
                  {device.active && device.membership?.role === "admin" ? "Downgrade to Editor" : `Review ${roleLabel(role)} access`}
                </Text>
              </Pressable>
            ))}
            {device.active ? (
              <Pressable accessibilityRole="button" onPress={() => choose(device, null)} style={styles.button}>
                <Text style={styles.buttonText}>Review revocation</Text>
              </Pressable>
            ) : null}
          </View>
        </View>
      )) : null}
      {review ? (
        <View style={styles.row}>
          <Text style={styles.heading}>Confirm workspace access change</Text>
          <Text style={styles.copy}>Device: {review.device.name} ({deviceReference(review.device)})</Text>
          <Text style={styles.copy}>Workspace: {review.selection.workspaceName}</Text>
          <Text style={styles.copy}>{review.selection.workspaceDirectory}</Text>
          <Text style={styles.copy}>Current: {memberLabel(review.device)}</Text>
          <Text style={styles.copy}>
            New role: {review.selection.role ? roleLabel(review.selection.role) : "None (revoke access)"}
          </Text>
          {review.selection.role === "admin" ? (
            <Text style={styles.copy}>
              Admin includes Editor access and can export promoted shared notes. Workspace-local notes stay private.
            </Text>
          ) : review.selection.role === "editor" ? (
            <Text style={styles.copy}>Editor can review experiments, use permitted Swarm controls and search shared notes.</Text>
          ) : (
            <Text style={styles.copy}>This removes the workspace role. The device stays paired.</Text>
          )}
          <View style={styles.actions}>
            <Pressable accessibilityRole="button" disabled={saving} onPress={() => setReview(null)} style={styles.button}>
              <Text style={styles.buttonText}>Cancel</Text>
            </Pressable>
            <Pressable accessibilityRole="button" disabled={saving} onPress={() => void confirm()} style={[styles.button, styles.primary]}>
              <Text style={[styles.buttonText, styles.primaryText]}>
                {saving ? "Saving…" : review.selection.role ? `Confirm ${roleLabel(review.selection.role)} access` : "Confirm revocation"}
              </Text>
            </Pressable>
          </View>
        </View>
      ) : null}
      {!loading && !review ? (
        <Pressable accessibilityRole="button" disabled={saving} onPress={() => void load()} style={styles.button}>
          <Text style={styles.buttonText}>Refresh paired devices</Text>
        </Pressable>
      ) : null}
    </View>
  </>);
}

const styles = StyleSheet.create({
  card: { marginTop: 12, padding: 16, borderRadius: 14, backgroundColor: "#1e2631" },
  heading: { color: "#f7f8fa", fontSize: 15, fontWeight: "700" },
  copy: { color: "#b7c1ce", fontSize: 13, lineHeight: 18, marginTop: 5 },
  row: { marginTop: 12, paddingTop: 12, borderTopWidth: 1, borderTopColor: "#465365" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  button: { alignSelf: "flex-start", paddingVertical: 8, paddingHorizontal: 12, marginTop: 8, borderRadius: 9, backgroundColor: "#2a3544" },
  buttonText: { color: "#dce3eb", fontWeight: "700", fontSize: 13 },
  primary: { backgroundColor: "#f1b24a" },
  primaryText: { color: "#231b0e" },
  error: { color: "#ff9f9f", marginTop: 8 },
  status: { color: "#62d69a", marginTop: 8 },
});
