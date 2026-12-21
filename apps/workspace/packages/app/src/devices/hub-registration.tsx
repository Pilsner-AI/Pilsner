import { useEffect, useRef, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { SettingsCard, SettingsRow, SettingsSection } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { confirmDialog } from "@/utils/confirm-dialog";
import { HubWorkspaceGrantForm, type WorkspaceGrant } from "./hub-workspace-grant-form";

type Status = Awaited<ReturnType<DaemonClient["getHubStatus"]>>["status"];
type Review = { requestId: string; expiresAt: number };
type Action = "check" | "disconnect" | "revoke" | "enroll" | "grant";
type Enrollment = { origin: string; token: string };
const REVIEW_TTL_MS = 30_000;

function canonicalHubOrigin(input: string): string | null {
  const value = input.trim();
  if (!/^https?:\/\/[^/?#\\\s@]+\/?$/i.test(value)) return null;
  try {
    const url = new URL(value);
    const loopback = ["127.0.0.1", "[::1]", "localhost"].includes(url.hostname);
    return url.protocol === "https:" || (url.protocol === "http:" && loopback) ? url.origin : null;
  } catch {
    return null;
  }
}

function HubEnrollmentForm({ onCancel, onSubmit }: {
  onCancel: () => void;
  onSubmit: (enrollment: Enrollment) => void;
}) {
  const { t } = useTranslation();
  const [originText, setOriginText] = useState("");
  const [tokenText, setTokenText] = useState("");
  const [submitted, setSubmitted] = useState(false);
  const origin = canonicalHubOrigin(originText);
  const token = tokenText.trim();
  const validToken = /^[a-f0-9]{64}$/i.test(token);
  return (
    <View style={styles.enrollment} testID="hub-registration-enrollment-form">
      <Field label={t("devices.hub.enrollment.origin")}
        error={submitted && !origin ? t("devices.hub.enrollment.originError") : undefined}>
        <FormTextInput
          accessibilityLabel={t("devices.hub.enrollment.origin")}
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect={false}
          keyboardType="url"
          maxLength={2048}
          onChangeText={setOriginText}
          testID="hub-registration-enrollment-origin"
        />
      </Field>
      <Field label={t("devices.hub.enrollment.token")}
        error={submitted && !validToken ? t("devices.hub.enrollment.tokenError") : undefined}>
        <FormTextInput
          accessibilityLabel={t("devices.hub.enrollment.token")}
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect={false}
          secureTextEntry
          maxLength={256}
          onChangeText={setTokenText}
          testID="hub-registration-enrollment-token"
        />
      </Field>
      <View style={styles.actions}>
        <Button variant="secondary" onPress={onCancel} testID="hub-registration-enrollment-cancel">
          {t("common.actions.cancel")}
        </Button>
        <Button onPress={() => {
          setSubmitted(true);
          if (origin && validToken) onSubmit({ origin, token });
        }} testID="hub-registration-enrollment-submit">
          {t("devices.hub.enrollment.review")}
        </Button>
      </View>
    </View>
  );
}

export function HubRegistration({ serverId, canDisconnect, canRevokeExecution, canEnroll, canGrantWorkspaces }: {
  serverId: string;
  canDisconnect: boolean;
  canRevokeExecution: boolean;
  canEnroll: boolean;
  canGrantWorkspaces: boolean;
}) {
  const client = useHostRuntimeClient(serverId);
  const { t } = useTranslation();
  const [status, setStatus] = useState<Status | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [pending, setPending] = useState<Action | null>(null);
  const [failed, setFailed] = useState(false);
  const [completed, setCompleted] = useState<"revoke" | "enroll" | "grant" | null>(null);
  const [formReviewId, setFormReviewId] = useState<string | null>(null);
  const [grantReviewId, setGrantReviewId] = useState<string | null>(null);
  const generation = useRef(0);
  const busy = useRef(false);
  const origin = status?.hubOrigin;
  const registered = status?.state === "connected" && !!origin;
  const canExecute = registered && status.permissions.includes("hub.execute");
  const absent = status?.state === "not_connected";
  const enrollmentFormOpen = canEnroll && absent && !!review && formReviewId === review.requestId;
  const canGrant = canGrantWorkspaces && registered && status.permissions.length === 0;
  const grantFormOpen = canGrant && !!review && grantReviewId === review.requestId;

  useEffect(() => {
    setStatus(null);
    setReview(null);
    setPending(null);
    setFailed(false);
    setCompleted(null);
    setFormReviewId(null);
    setGrantReviewId(null);
    busy.current = false;
    return () => { generation.current++; };
  }, [client, canDisconnect, canRevokeExecution, canEnroll, canGrantWorkspaces]);

  useEffect(() => {
    if (!review) return;
    const timer = setTimeout(
      () => setReview((current) => current === review ? null : current),
      Math.max(0, review.expiresAt - Date.now()),
    );
    return () => clearTimeout(timer);
  }, [review]);

  async function run(action: Action, input?: Enrollment | WorkspaceGrant) {
    if (!client || busy.current) return;
    const enrollment = input && "origin" in input ? input : undefined;
    const grant = input && "workspaces" in input ? input : undefined;
    if (action !== "check" && (
      !review || Date.now() >= review.expiresAt ||
      (action === "enroll" ? !enrollmentFormOpen || !enrollment :
        action === "grant" ? !grantFormOpen || !grant : !registered ||
        (action === "disconnect" ? !canDisconnect : !canRevokeExecution || !canExecute))
    )) return;
    const current = ++generation.current;
    busy.current = true;
    setPending(action);
    setFailed(false);
    setFormReviewId(null);
    setGrantReviewId(null);
    try {
      if (action === "check") {
        setReview(null);
        setCompleted(null);
        // Count the round trip against the review lifetime.
        const expiresAt = Date.now() + REVIEW_TTL_MS;
        const result = await client.getHubStatus();
        if (current !== generation.current) return;
        setStatus(result.status);
        if (Date.now() < expiresAt && (
          (result.status.state === "connected" && result.status.hubOrigin) ||
          (canEnroll && result.status.state === "not_connected")
        )) {
          setReview({ requestId: result.requestId, expiresAt });
        }
      } else if (action === "enroll" && enrollment && review) {
        const accepted = await confirmDialog({
          title: t("devices.hub.enrollment.confirmTitle"),
          message: t("devices.hub.enrollment.confirmMessage", { origin: enrollment.origin }),
          cancelLabel: t("common.actions.cancel"),
          confirmLabel: t("devices.hub.enrollment.connect"),
        });
        if (!accepted || current !== generation.current) return;
        setReview(null);
        if (Date.now() >= review.expiresAt) return;
        const result = await client.connectHub(enrollment.origin, enrollment.token, [], review.requestId);
        if (current !== generation.current) return;
        if (result.status.state !== "connected" || result.status.hubOrigin !== enrollment.origin ||
            result.status.permissions.length !== 0) throw new Error("Unexpected Hub enrollment receipt");
        setStatus(result.status);
        setCompleted("enroll");
      } else if (action === "grant" && grant && review) {
        const scopes = grant.workspaces.map(({ id, project, name, path }) => {
          const label = project === name ? name : `${project} / ${name}`;
          return `- ${label} (${path}) [${id}]`.replace(/[\u0000-\u001f\u007f]/g, " ");
        }).join("\n");
        const accepted = await confirmDialog({
          title: t("devices.hub.workspaceGrant.confirmTitle"),
          message: t("devices.hub.workspaceGrant.confirmMessage", { origin, scopes }),
          cancelLabel: t("common.actions.cancel"),
          confirmLabel: t("devices.hub.workspaceGrant.approve"),
        });
        if (!accepted || current !== generation.current) return;
        setReview(null);
        if (Date.now() >= review.expiresAt) return;
        const result = await client.grantHubWorkspaces(
          grant.workspaces.map(({ id }) => id), grant.enrollmentToken, review.requestId,
        );
        if (current !== generation.current) return;
        if (result.status.state !== "connected" || result.status.hubOrigin !== origin ||
            result.status.daemonId !== status?.daemonId ||
            result.status.permissions.length !== 1 || result.status.permissions[0] !== "hub.execute") {
          throw new Error("Unexpected Hub workspace approval receipt");
        }
        setStatus(result.status);
        setCompleted("grant");
      } else if (review) {
        const revoke = action === "revoke";
        const accepted = await confirmDialog({
          title: revoke ? t("devices.hub.revokeConfirmTitle") : t("devices.hub.confirmTitle"),
          message: revoke
            ? t("devices.hub.revokeConfirmMessage", { origin })
            : t("devices.hub.confirmMessage", { origin }),
          cancelLabel: t("common.actions.cancel"),
          confirmLabel: revoke ? t("devices.hub.revokeExecution") : t("devices.hub.disconnect"),
          destructive: true,
        });
        if (!accepted || current !== generation.current) return;
        // The review may have expired while the confirmation was open.
        setReview(null);
        if (Date.now() >= review.expiresAt) return;
        const result = revoke
          ? await client.updateHubPermissions({ revoke: ["hub.execute"] }, review.requestId)
          : await client.disconnectHub(false, review.requestId);
        if (current !== generation.current) return;
        if (revoke && (result.status.state !== "connected" ||
            result.status.hubOrigin !== origin || result.status.daemonId !== status?.daemonId ||
            result.status.permissions.length !== 0)) {
          throw new Error("Unexpected Hub permissions receipt");
        }
        // Receipts describe the result but never authorize the next operation.
        setStatus(result.status);
        setCompleted(revoke ? "revoke" : null);
      }
    } catch {
      if (current === generation.current) {
        setStatus(null);
        setReview(null);
        setCompleted(null);
        setFailed(true);
      }
    } finally {
      if (current === generation.current) {
        busy.current = false;
        setPending(null);
      }
    }
  }

  let label = t("devices.hub.registration");
  if (registered) label = t("devices.hub.registered");
  else if (absent) label = t("devices.hub.absent");
  else if (status) label = t("devices.hub.unverified");

  return (
    <SettingsSection title="Hub">
      <SettingsCard testID="hub-registration-card">
        <SettingsRow
          label={label}
          hint={origin ?? undefined}
          error={failed ? t("devices.hub.failure") : undefined}
          errorTestID="hub-registration-failure"
        >
          <Button
            testID="hub-registration-check"
            disabled={!client || !!pending}
            loading={pending === "check"}
            onPress={() => void run("check")}
          >
            {t("devices.hub.check")}
          </Button>
        </SettingsRow>
        {canEnroll && absent ? (
          enrollmentFormOpen ? (
            <HubEnrollmentForm
              onCancel={() => setFormReviewId(null)}
              onSubmit={(enrollment) => void run("enroll", enrollment)}
            />
          ) : (
            <SettingsRow hint={!review && !pending ? t("devices.hub.reviewRequired") : undefined}>
              <Button
                disabled={!client || !!pending || !review}
                loading={pending === "enroll"}
                onPress={() => {
                  if (review && Date.now() < review.expiresAt) setFormReviewId(review.requestId);
                }}
                testID="hub-registration-enroll"
              >
                {t("devices.hub.enrollment.connect")}
              </Button>
            </SettingsRow>
          )
        ) : null}
        {registered ? (
          <>
            <SettingsRow
              label={canExecute ? t("devices.hub.execution") : t("devices.hub.presence")}
              hint={completed === "revoke" ? t("devices.hub.executionRemoved") :
                completed === "enroll" ? t("devices.hub.enrollment.connected") :
                completed === "grant" ? t("devices.hub.workspaceGrant.approved") : undefined}
            />
            {!review && (canDisconnect || canGrant || (canRevokeExecution && canExecute)) ? (
              <SettingsRow hint={t("devices.hub.reviewRequired")} />
            ) : null}
            {grantFormOpen && client ? (
              <HubWorkspaceGrantForm
                client={client}
                onCancel={() => setGrantReviewId(null)}
                onSubmit={(grant) => void run("grant", grant)}
              />
            ) : canGrant ? (
              <SettingsRow>
                <Button
                  disabled={!client || !!pending || !review}
                  loading={pending === "grant"}
                  onPress={() => {
                    if (review && Date.now() < review.expiresAt) setGrantReviewId(review.requestId);
                  }}
                  testID="hub-registration-grant"
                >
                  {t("devices.hub.workspaceGrant.approve")}
                </Button>
              </SettingsRow>
            ) : null}
            {canRevokeExecution && canExecute ? (
              <SettingsRow>
                <Button
                  testID="hub-registration-revoke-execution"
                  disabled={!client || !!pending || !review}
                  loading={pending === "revoke"}
                  onPress={() => void run("revoke")}
                >
                  {t("devices.hub.revokeExecution")}
                </Button>
              </SettingsRow>
            ) : null}
            {canDisconnect ? (
              <SettingsRow>
                <Button
                  testID="hub-registration-disconnect"
                  disabled={!client || !!pending || !review}
                  loading={pending === "disconnect"}
                  onPress={() => void run("disconnect")}
                >
                  {t("devices.hub.disconnect")}
                </Button>
              </SettingsRow>
            ) : null}
          </>
        ) : null}
      </SettingsCard>
    </SettingsSection>
  );
}

const styles = StyleSheet.create((theme) => ({
  enrollment: { padding: theme.spacing[4], gap: theme.spacing[3] },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
}));
