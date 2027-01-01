import { useCallback, useEffect, useRef, useState } from "react";
import { AppState, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { SettingsCard, SettingsRow } from "@/components/settings";
import type {
  RelayFailure,
  RelayLink,
  RelayRegistration,
  RelayReview,
} from "./native-relay-link-contract";
import { NativeRelayReader } from "./native-relay-reader";
import { NativeRelayWorkspace } from "./native-relay-workspace";
import { PairedHostJoinScanner } from "./paired-host-join-scanner";
import { NATIVE_INVITATION_LIMIT as invitationLimit } from "./native-invitation";

const joinKey = "devices.hosts.join";
const key = "devices.nativeRelay";

export function NativeRelayAccess({
  link,
  initialInvitation,
}: {
  link: RelayLink;
  initialInvitation?: string;
}) {
  const { t } = useTranslation();
  const [registrations, setRegistrations] = useState<RelayRegistration[]>([]);
  const [activeHost, setActiveHost] = useState<{
    host: RelayRegistration; view: "agents" | "workspaces"; grantCheckUntil?: number;
  } | null>(null);
  const [forgetHost, setForgetHost] = useState<RelayRegistration | null>(null);
  const [adding, setAdding] = useState(Boolean(initialInvitation));
  const [review, setReview] = useState<RelayReview | null>(null);
  const [hasInvitation, setHasInvitation] = useState(false);
  const [deviceName, setDeviceName] = useState("");
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RelayFailure | "expired" | null>(null);
  const draft = useRef("");
  const currentReview = useRef<RelayReview | null>(null);
  const recentPair = useRef<{ id: string; until: number } | null>(null);
  const pending = useRef(false);
  const lifetime = useRef(0);

  const dismiss = useCallback(() => {
    const candidate = currentReview.current;
    currentReview.current = null;
    if (candidate) void link({ op: "dismiss", reviewId: candidate.reviewId });
  }, [link]);

  const run = useCallback(async (task: (isCurrent: () => boolean) => Promise<void>) => {
    if (pending.current) return;
    const generation = lifetime.current;
    const isCurrent = () => generation === lifetime.current;
    pending.current = true;
    setBusy(true);
    setError(null);
    try {
      await task(isCurrent);
    } catch {
      if (isCurrent()) setError("unavailable");
    } finally {
      if (isCurrent()) {
        pending.current = false;
        setBusy(false);
      }
    }
  }, []);

  const reload = useCallback(
    () =>
      run(async (isCurrent) => {
        const reply = await link({ op: "list" });
        if (!isCurrent()) return;
        if (reply.ok) setRegistrations(reply.result);
        else setError(reply.error);
      }),
    [link, run],
  );

  const preview = useCallback((scanned?: string, loadRegistrations = false) => {
    if (pending.current) return;
    const invitation = (scanned ?? draft.current).trim();
    if (!invitation) return;
    draft.current = "";
    setHasInvitation(false);
    if (invitation.length > invitationLimit) {
      setError("invalid");
      return;
    }
    void run(async (isCurrent) => {
      if (loadRegistrations) {
        const list = await link({ op: "list" });
        if (!isCurrent()) return;
        if (list.ok) setRegistrations(list.result);
      }
      const reply = await link({ op: "review", invitation });
      if (!isCurrent()) {
        if (reply.ok) void link({ op: "dismiss", reviewId: reply.result.reviewId });
        return;
      }
      if (!reply.ok) {
        setError(reply.error);
        return;
      }
      currentReview.current = reply.result;
      setReview(reply.result);
    });
  }, [link, run]);

  useEffect(() => {
    if (initialInvitation) preview(initialInvitation, true);
    else void reload();
    const app = AppState.addEventListener("change", (status) => {
      if (status !== "background") return;
      lifetime.current++;
      pending.current = false;
      draft.current = "";
      dismiss();
      setHasInvitation(false);
      setReview(null);
      setAdding(false);
      setDeviceName("");
      setLabel("");
      setBusy(false);
      setActiveHost(null);
      recentPair.current = null;
      setForgetHost(null);
      setError(null);
    });
    return () => {
      lifetime.current++;
      pending.current = false;
      draft.current = "";
      dismiss();
      app.remove();
    };
  }, [dismiss, initialInvitation, preview, reload]);

  useEffect(() => {
    if (!review || busy) return;
    const expire = setTimeout(
      () => {
        if (currentReview.current !== review) return;
        dismiss();
        setReview(null);
        setError("expired");
      },
      Math.min(2_147_483_647, Math.max(0, review.expiresAt - Date.now())),
    );
    return () => clearTimeout(expire);
  }, [busy, dismiss, review]);

  function cancel() {
    dismiss();
    draft.current = "";
    setHasInvitation(false);
    setAdding(false);
    setReview(null);
    setDeviceName("");
    setLabel("");
    setError(null);
  }


  function join() {
    const candidate = currentReview.current;
    if (!candidate || !deviceName.trim()) return;
    if (candidate.expiresAt <= Date.now()) {
      dismiss();
      setReview(null);
      setError("expired");
      return;
    }
    void run(async (isCurrent) => {
      currentReview.current = null;
      const reply = await link({
        op: "join",
        reviewId: candidate.reviewId,
        deviceName: deviceName.trim(),
        ...(label.trim() ? { label: label.trim() } : {}),
      });
      if (!isCurrent()) return;
      cancel();
      if (reply.ok) {
        recentPair.current = { id: reply.result.registrationId, until: Date.now() + 15_000 };
        setRegistrations((items) => [
          ...items.filter((item) => item.registrationId !== reply.result.registrationId),
          reply.result,
        ]);
      } else {
        setError(reply.error);
        if (reply.error === "uncertain") {
          const list = await link({ op: "list" });
          if (isCurrent() && list.ok) setRegistrations(list.result);
        }
      }
    });
  }

  function changeHost(host: RelayRegistration, forget: boolean) {
    const registrationId = host.registrationId;
    void run(async (isCurrent) => {
      const result = forget
        ? await link({ op: "forget", registrationId })
        : await link({ op: "enable", registrationId, enabled: !host.enabled });
      if (!isCurrent()) return;
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setForgetHost(null);
      setRegistrations((items) =>
        forget
          ? items.filter((item) => item.registrationId !== registrationId)
          : items.map((item) =>
              item.registrationId === registrationId ? { ...item, enabled: !host.enabled } : item,
            ),
      );
    });
  }

  if (activeHost) {
    const props = { link, host: activeHost.host, onBack: () => setActiveHost(null) };
    return activeHost.view === "agents" ? <NativeRelayReader {...props} /> :
      <NativeRelayWorkspace {...props} grantCheckUntil={activeHost.grantCheckUntil} />;
  }

  return (
    <View style={styles.content} testID="native-relay-access">
      <Text style={styles.note}>{t(`${key}.description`)}</Text>
      {registrations.map((host) => (
        <SettingsCard key={host.registrationId}>
          <SettingsRow>
            <View style={styles.content}>
              <Text style={styles.heading}>{host.label || host.serverId}</Text>
              {host.label ? <Text style={styles.note}>{host.serverId}</Text> : null}
              {!host.enabled ? <Text style={styles.note}>{t(`${key}.disabled`)}</Text> : null}
              {forgetHost?.registrationId === host.registrationId ? (
                <>
                  <Text style={styles.note}>
                    {t(`${key}.forgetConfirm`, { host: host.label || host.serverId })}
                  </Text>
                  <View style={styles.actions}>
                    <Button disabled={busy} onPress={() => changeHost(host, true)}>
                      {t(`${key}.forget`)}
                    </Button>
                    <Button variant="secondary" disabled={busy} onPress={() => setForgetHost(null)}>
                      {t("common.actions.cancel")}
                    </Button>
                  </View>
                </>
              ) : (
                <View style={styles.actions}>
                  <Button disabled={busy || !host.enabled} onPress={() => setActiveHost({ host, view: "agents" })}>
                    {t(`${key}.read`)}
                  </Button>
                  <Button variant="secondary" disabled={busy || !host.enabled}
                    onPress={() => {
                      const pair = recentPair.current;
                      const grantCheckUntil = pair?.id === host.registrationId ? pair.until : undefined;
                      if (grantCheckUntil !== undefined) recentPair.current = null;
                      setActiveHost({ host, view: "workspaces", grantCheckUntil });
                    }}>
                    {t(`${key}.workspaces`)}
                  </Button>
                  <Button
                    variant="secondary"
                    disabled={busy}
                    onPress={() => changeHost(host, false)}
                  >
                    {t(`${key}.${host.enabled ? "disable" : "enable"}`)}
                  </Button>
                  <Button variant="secondary" disabled={busy} onPress={() => setForgetHost(host)}>
                    {t(`${key}.forget`)}
                  </Button>
                </View>
              )}
            </View>
          </SettingsRow>
        </SettingsCard>
      ))}
      {!adding ? (
        <View style={styles.actions}>
          <Button disabled={busy} onPress={() => setAdding(true)}>
            {t(`${joinKey}.open`)}
          </Button>
          <Button variant="secondary" disabled={busy} onPress={() => void reload()}>
            {t(`${key}.refresh`)}
          </Button>
        </View>
      ) : review ? (
        <>
          <Text style={styles.heading}>{t(`${joinKey}.previewTitle`)}</Text>
          <Text style={styles.note}>{t(`${joinKey}.server`, { serverId: review.serverId })}</Text>
          <Text style={styles.note}>{t(`${joinKey}.relay`, { origin: review.relayOrigin })}</Text>
          <Field label={t(`${joinKey}.device`)} hint={t(`${joinKey}.deviceHint`)}>
            <FormTextInput
              editable={!busy}
              accessibilityLabel={t(`${joinKey}.device`)}
              onChangeText={setDeviceName}
              maxLength={80}
            />
          </Field>
          <Field label={t(`${joinKey}.label`)}>
            <FormTextInput
              editable={!busy}
              accessibilityLabel={t(`${joinKey}.label`)}
              onChangeText={setLabel}
              maxLength={256}
            />
          </Field>
          <View style={styles.actions}>
            <Button disabled={busy || !deviceName.trim()} loading={busy} onPress={join}>
              {t(`${joinKey}.confirm`)}
            </Button>
            <Button variant="secondary" disabled={busy} onPress={cancel}>
              {t("common.actions.cancel")}
            </Button>
          </View>
        </>
      ) : (
        <>
          {!busy ? (
            <>
              <Field label={t(`${joinKey}.invitation`)} hint={t(`${joinKey}.invitationHint`)}>
                <FormTextInput
                  accessibilityLabel={t(`${joinKey}.invitation`)}
                  secureTextEntry
                  maxLength={invitationLimit}
                  autoCapitalize="none"
                  autoComplete="off"
                  autoCorrect={false}
                  spellCheck={false}
                  onChangeText={(value) => {
                    draft.current = value;
                    setHasInvitation(!!value.trim());
                  }}
                />
              </Field>
              <PairedHostJoinScanner onInvitation={preview} />
            </>
          ) : null}
          <View style={styles.actions}>
            <Button disabled={busy || !hasInvitation} loading={busy} onPress={() => preview()}>
              {t(`${joinKey}.preview`)}
            </Button>
            <Button variant="secondary" disabled={busy} onPress={cancel}>
              {t("common.actions.cancel")}
            </Button>
          </View>
        </>
      )}
      {error ? (
        <Text style={styles.error} accessibilityLiveRegion="polite">
          {t(`${key}.error.${error}`)}
        </Text>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { width: "100%", gap: theme.spacing[3] },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  error: { color: theme.colors.destructive },
}));
