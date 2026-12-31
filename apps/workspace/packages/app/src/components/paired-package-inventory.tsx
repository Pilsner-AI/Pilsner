import type { DaemonClient } from "@getpaseo/client";
import {
  WorkspacePackageInventoryResponseSchema,
  type WorkspacePackageInventory,
} from "@getpaseo/protocol/capability-package";
import { randomUUID } from "expo-crypto";
import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import type { RelayLink } from "@/devices/native-relay-link-contract";
import { Button } from "./ui/button";

type Props = { workspaceId: string; onAccessLost?: () => void } &
  ({ client: DaemonClient } | { registrationId: string; link: RelayLink });

export function PairedPackageInventory(props: Props) {
  const { workspaceId } = props;
  const source = "client" in props ? props.client : props.link;
  const registration = "link" in props ? props.registrationId : null;
  const [state, setState] = useState<"closed" | "loading" | "denied" | WorkspacePackageInventory>("closed");
  const pending = useRef<string | null>(null);
  function close() {
    pending.current = null;
    setState("closed");
  }
  useLayoutEffect(() => {
    close();
    return () => { pending.current = null; };
  }, [source, registration, workspaceId]);

  async function load() {
    if (pending.current) return;
    const requestId = randomUUID();
    pending.current = requestId;
    setState("loading");
    try {
      let result: unknown;
      if ("link" in props) {
        const reply = await props.link({
          op: "packageInventory", registrationId: props.registrationId,
          request: { type: "workspace.packages.inventory.request", requestId, workspaceId },
        });
        if (!reply.ok) throw new Error();
        result = reply.result;
      } else {
        const payload = await props.client.getWorkspacePackageInventory(workspaceId, requestId);
        result = { type: "workspace.packages.inventory.response", payload };
      }
      if (pending.current !== requestId) return;
      const { payload } = WorkspacePackageInventoryResponseSchema.parse(result);
      if (payload.requestId !== requestId || payload.workspaceId !== workspaceId ||
          new Set(payload.packages.map(item => item.id + "@" + item.version)).size !== payload.packages.length) {
        throw new Error();
      }
      setState(payload);
    } catch {
      if (pending.current !== requestId) return;
      setState("denied");
      props.onAccessLost?.();
    } finally {
      if (pending.current === requestId) pending.current = null;
    }
  }

  if (state === "closed") {
    return <Button variant="secondary" onPress={() => void load()}>Open shared packages</Button>;
  }
  return <View style={styles.section}>
    <View style={styles.header}>
      <Text accessibilityRole="header" style={styles.title}>Workspace packages</Text>
      <Button size="sm" variant="ghost" accessibilityLabel="Close package inventory" onPress={close}>Close</Button>
    </View>
    {state === "denied" ? <Text accessibilityRole="alert" style={styles.note}>
      Package inventory is unavailable. Ask the workspace owner for access.
    </Text> : null}
    <Button disabled={state === "loading"} loading={state === "loading"} onPress={() => void load()}>
      Refresh package inventory
    </Button>
    {typeof state === "object" ? <>
      <Text style={styles.note}>{state.packages.length
        ? "A pin fixes the version used by this workspace. Manage packages on the host."
        : "No packages are installed in this workspace."}</Text>
      {state.packages.map(item => <View key={item.id + "@" + item.version} style={styles.row}>
        <Text accessibilityRole="header" style={styles.title}>{item.id} v{item.version}</Text>
        <Text style={styles.note}>{item.enabled ? "Enabled" : "Disabled"}{" \u00b7 "}{item.pinned ? "Pinned" : "Not pinned"}</Text>
      </View>)}
      {state.hasMore ? <Text style={styles.note}>Showing the first 64 versions. Open the host to see all versions.</Text> : null}
    </> : null}
  </View>;
}

const styles = StyleSheet.create(theme => ({
  section: { width: "100%", gap: theme.spacing[3] },
  header: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: theme.spacing[2] },
  title: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  row: { borderTopWidth: 1, borderColor: theme.colors.border, gap: theme.spacing[1], paddingVertical: theme.spacing[2] },
}));
