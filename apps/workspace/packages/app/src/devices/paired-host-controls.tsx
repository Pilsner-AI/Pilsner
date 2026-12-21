import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { HostSummary } from "@getpaseo/protocol/hosts";
import { SettingsRow } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { confirmDialog } from "@/utils/confirm-dialog";

type Action = "probe" | "rename" | "toggle" | "forget";

export function PairedHostControls({
  client,
  host,
  canProbe,
}: {
  client: DaemonClient;
  host: HostSummary;
  canProbe: boolean;
}) {
  const { t } = useTranslation();
  const { registrationId } = host;
  const request = useRef<{ action: Action; controller: AbortController } | null>(null);
  const [pending, setPending] = useState<Action | null>(null);
  const [failed, setFailed] = useState(false);
  const [removed, setRemoved] = useState(false);
  const [probeResult, setProbeResult] = useState<"reachable" | "failed" | null>(null);
  const [editor, setEditor] = useState<{ original: string | null; value: string } | null>(null);
  const editing = editor?.original === host.label ? editor : null;
  const inputLabel = t("devices.hosts.controls.label");

  useLayoutEffect(() => {
    setPending(null);
    setFailed(false);
    setRemoved(false);
    setProbeResult(null);
    setEditor(null);
    return () => {
      request.current?.controller.abort();
      request.current = null;
    };
  }, [client, registrationId]);

  useLayoutEffect(() => {
    setProbeResult(null);
    if (request.current?.action === "probe") request.current.controller.abort();
  }, [host.enabled, canProbe]);

  async function run(action: Action, label?: string | null) {
    if (request.current || removed || !client.isConnected) return;
    if (action === "probe" && (!host.enabled || !canProbe)) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = { action, controller };
    setPending(action);
    setFailed(false);
    try {
      if (action === "probe") {
        const result = await client.probePairedHost(registrationId, signal);
        if (!signal.aborted) setProbeResult(result.reachable ? "reachable" : "failed");
      } else if (action === "forget") {
        const accepted = await confirmDialog({
          title: t("devices.hosts.controls.forgetTitle"),
          message: t("devices.hosts.controls.forgetMessage"),
          confirmLabel: t("devices.hosts.controls.forget"),
          cancelLabel: t("common.actions.cancel"),
          destructive: true,
        });
        if (!accepted || signal.aborted || !client.isConnected) return;
        await client.removeHost(registrationId);
        if (!signal.aborted) setRemoved(true);
      } else {
        const patch = action === "toggle" ? { enabled: !host.enabled } : { label: label ?? null };
        const updated = await client.updateHost(registrationId, patch);
        if (updated.registrationId !== registrationId) throw new Error("Unexpected registration");
        if (!signal.aborted) setEditor(null);
      }
    } catch {
      if (!signal.aborted) {
        if (action === "probe") setProbeResult("failed");
        else setFailed(true);
      }
    } finally {
      if (request.current?.controller === controller) {
        request.current = null;
        setPending(null);
      }
    }
  }

  if (removed) return null;
  const busy = pending !== null;
  const probeStatus = pending === "probe" ? "checking" : probeResult;
  return (
    <SettingsRow>
      <View style={styles.content}>
        {canProbe && host.enabled ? (
          <View>
            <Button variant="secondary" disabled={busy} onPress={() => void run("probe")}>
              {t("devices.hosts.probe")}
            </Button>
            {probeStatus ? (
              <Text style={styles.status} accessibilityLiveRegion="polite">
                {t(`devices.hosts.probeStatus.${probeStatus}`)}
              </Text>
            ) : null}
          </View>
        ) : null}
        {editing ? (
          <View>
            <Field label={inputLabel}>
              <FormTextInput
                accessibilityLabel={inputLabel}
                editable={!busy}
                maxLength={256}
                initialValue={editing.original ?? ""}
                onChangeText={(value) => setEditor({ ...editing, value })}
              />
            </Field>
            <View style={styles.actions}>
              <Button
                disabled={busy || !editing.value.trim() || editing.value.trim() === host.label}
                onPress={() => void run("rename", editing.value.trim())}
              >
                {t("common.actions.save")}
              </Button>
              <Button variant="secondary" disabled={busy} onPress={() => setEditor(null)}>
                {t("common.actions.cancel")}
              </Button>
            </View>
          </View>
        ) : (
          <View style={styles.actions}>
            <Button
              variant="secondary"
              disabled={busy}
              onPress={() => setEditor({ original: host.label, value: host.label ?? "" })}
            >
              {t("devices.hosts.controls.rename")}
            </Button>
            {host.label !== null ? (
              <Button variant="secondary" disabled={busy} onPress={() => void run("rename", null)}>
                {t("devices.hosts.controls.clearLabel")}
              </Button>
            ) : null}
          </View>
        )}
        <View style={styles.actions}>
          <Button variant="secondary" disabled={busy} onPress={() => void run("toggle")}>
            {t(host.enabled ? "devices.hosts.controls.disable" : "devices.hosts.controls.enable")}
          </Button>
          <Button variant="destructive" disabled={busy} onPress={() => void run("forget")}>
            {t("devices.hosts.controls.forget")}
          </Button>
        </View>
        {failed ? (
          <Text style={styles.error} accessibilityLiveRegion="polite">
            {t("devices.hosts.controls.failure")}
          </Text>
        ) : null}
      </View>
    </SettingsRow>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { width: "100%", gap: 8, alignItems: "stretch" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  status: { color: theme.colors.foregroundMuted, marginTop: 4 },
  error: { color: theme.colors.destructive },
}));
