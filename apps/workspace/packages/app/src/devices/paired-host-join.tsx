import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { SettingsCard, SettingsRow } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { PairedHostJoinScanner } from "./paired-host-join-scanner";

type Review = Awaited<ReturnType<DaemonClient["reviewPairedHostInvitation"]>>;

export function PairedHostJoin({
  client,
  reconcile,
}: {
  client: DaemonClient;
  reconcile: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [hasInvitation, setHasInvitation] = useState(false);
  const [review, setReview] = useState<Review | null>(null);
  const [deviceName, setDeviceName] = useState("");
  const [label, setLabel] = useState("");
  const [pending, setPending] = useState<"review" | "join" | null>(null);
  const [message, setMessage] = useState<"expired" | "invalid" | "unknown" | null>(null);
  const invitation = useRef("");
  const active = useRef<AbortController | null>(null);
  const savedReview = useRef<Review | null>(null);

  const releaseReview = useCallback(() => {
    const current = savedReview.current;
    savedReview.current = null;
    if (current && client.isConnected) {
      void client.dismissPairedHostReview(current.reviewId).catch(() => {});
    }
  }, [client]);

  const reset = useCallback((visible: boolean) => {
    active.current?.abort();
    active.current = null;
    releaseReview();
    invitation.current = "";
    setHasInvitation(false);
    setReview(null);
    setDeviceName("");
    setLabel("");
    setPending(null);
    setMessage(null);
    setOpen(visible);
  }, [releaseReview]);

  useLayoutEffect(() => {
    reset(false);
    return () => {
      active.current?.abort();
      active.current = null;
      invitation.current = "";
      releaseReview();
    };
  }, [releaseReview, reset]);

  useEffect(() => {
    if (!review || pending === "join") return;
    const timer = setTimeout(() => {
      if (savedReview.current !== review) return;
      reset(true);
      setMessage("expired");
    }, Math.max(0, review.expiresAt - Date.now()));
    return () => clearTimeout(timer);
  }, [review, pending, reset]);

  async function preview(scannedInvitation?: string) {
    const value = scannedInvitation ?? invitation.current.trim();
    if (active.current || !value || !client.isConnected) return;
    invitation.current = "";
    setHasInvitation(false);
    setMessage(null);
    setPending("review");
    const controller = new AbortController();
    active.current = controller;
    try {
      const next = await client.reviewPairedHostInvitation(value, controller.signal);
      if (controller.signal.aborted) {
        if (client.isConnected) void client.dismissPairedHostReview(next.reviewId).catch(() => {});
        return;
      }
      savedReview.current = next;
      setReview(next);
    } catch {
      if (!controller.signal.aborted) setMessage("invalid");
    } finally {
      if (active.current === controller) {
        active.current = null;
        setPending(null);
      }
    }
  }

  async function join() {
    const candidate = savedReview.current;
    if (!candidate || active.current || !deviceName.trim() || !client.isConnected) return;
    if (Date.now() >= candidate.expiresAt) {
      reset(true);
      setMessage("expired");
      return;
    }
    savedReview.current = null;
    const controller = new AbortController();
    active.current = controller;
    setPending("join");
    let unknown = false;
    try {
      await client.addReviewedHost(candidate.reviewId, deviceName.trim(), label.trim() || undefined);
    } catch {
      unknown = true;
    }
    if (controller.signal.aborted) return;
    // A lost response can follow a successful save. Read the directory once
    // and require a new review before any further attempt.
    void reconcile();
    reset(unknown);
    if (unknown) setMessage("unknown");
  }

  const key = "devices.hosts.join";
  return (
    <SettingsCard>
      <SettingsRow>
        {!open ? (
          <Button variant="secondary" onPress={() => reset(true)}>{t(`${key}.open`)}</Button>
        ) : (
          <View style={styles.content}>
            {review ? (
              <>
                <Text style={styles.heading}>{t(`${key}.previewTitle`)}</Text>
                <Text style={styles.note}>{t(`${key}.server`, { serverId: review.serverId })}</Text>
                <Text style={styles.note}>{t(`${key}.relay`, { origin: review.relayOrigin })}</Text>
                <Field label={t(`${key}.device`)} hint={t(`${key}.deviceHint`)}>
                  <FormTextInput
                    accessibilityLabel={t(`${key}.device`)}
                    maxLength={80}
                    editable={!pending}
                    onChangeText={setDeviceName}
                  />
                </Field>
                <Field label={t(`${key}.label`)}>
                  <FormTextInput
                    accessibilityLabel={t(`${key}.label`)}
                    maxLength={256}
                    editable={!pending}
                    onChangeText={setLabel}
                  />
                </Field>
                <View style={styles.actions}>
                  <Button disabled={!deviceName.trim() || !!pending} loading={pending === "join"} onPress={() => void join()}>
                    {t(`${key}.confirm`)}
                  </Button>
                  <Button variant="secondary" disabled={pending === "join"} onPress={() => reset(false)}>
                    {t("common.actions.cancel")}
                  </Button>
                </View>
              </>
            ) : (
              <>
                {pending !== "review" ? (
                  <>
                    <Field label={t(`${key}.invitation`)} hint={t(`${key}.invitationHint`)}>
                      <FormTextInput
                        accessibilityLabel={t(`${key}.invitation`)}
                        secureTextEntry
                        maxLength={16384}
                        autoCapitalize="none"
                        autoComplete="off"
                        autoCorrect={false}
                        spellCheck={false}
                        onChangeText={(value) => {
                          invitation.current = value;
                          setHasInvitation(!!value.trim());
                        }}
                      />
                    </Field>
                    <PairedHostJoinScanner client={client} onInvitation={(value) => void preview(value)} />
                  </>
                ) : null}
                <View style={styles.actions}>
                  <Button disabled={!hasInvitation || !!pending} loading={pending === "review"} onPress={() => void preview()}>
                    {t(`${key}.preview`)}
                  </Button>
                  <Button variant="secondary" onPress={() => reset(false)}>
                    {t("common.actions.cancel")}
                  </Button>
                </View>
              </>
            )}
            {message ? (
              <Text style={styles.error} accessibilityLiveRegion="polite">
                {t(`${key}.message.${message}`)}
              </Text>
            ) : null}
          </View>
        )}
      </SettingsRow>
    </SettingsCard>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { width: "100%", gap: 8, alignItems: "stretch" },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  error: { color: theme.colors.destructive },
}));
