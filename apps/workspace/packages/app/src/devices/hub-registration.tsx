import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { SettingsCard, SettingsRow, SettingsSection } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { confirmDialog } from "@/utils/confirm-dialog";

type Status = Awaited<ReturnType<DaemonClient["getHubStatus"]>>["status"];
type Review = { requestId: string; expiresAt: number };
type Action = "check" | "disconnect" | "revoke";
const REVIEW_TTL_MS = 30_000;

export function HubRegistration({ serverId, canDisconnect, canRevokeExecution }: {
  serverId: string;
  canDisconnect: boolean;
  canRevokeExecution: boolean;
}) {
  const client = useHostRuntimeClient(serverId);
  const { t } = useTranslation();
  const [status, setStatus] = useState<Status | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [pending, setPending] = useState<Action | null>(null);
  const [failed, setFailed] = useState(false);
  const [executionRemoved, setExecutionRemoved] = useState(false);
  const generation = useRef(0);
  const busy = useRef(false);
  const origin = status?.hubOrigin;
  const registered = status?.state === "connected" && !!origin;
  const canExecute = registered && status.permissions.includes("hub.execute");

  useEffect(() => {
    setStatus(null);
    setReview(null);
    setPending(null);
    setFailed(false);
    setExecutionRemoved(false);
    busy.current = false;
    return () => { generation.current++; };
  }, [client, canDisconnect, canRevokeExecution]);

  useEffect(() => {
    if (!review) return;
    const timer = setTimeout(
      () => setReview((current) => current === review ? null : current),
      Math.max(0, review.expiresAt - Date.now()),
    );
    return () => clearTimeout(timer);
  }, [review]);

  async function run(action: Action) {
    if (!client || busy.current) return;
    if (action !== "check" && (
      !registered || !review || Date.now() >= review.expiresAt ||
      (action === "disconnect" ? !canDisconnect : !canRevokeExecution || !canExecute)
    )) return;
    const current = ++generation.current;
    busy.current = true;
    setPending(action);
    setFailed(false);
    try {
      if (action === "check") {
        setReview(null);
        setExecutionRemoved(false);
        // Count the round trip against the review lifetime.
        const expiresAt = Date.now() + REVIEW_TTL_MS;
        const result = await client.getHubStatus();
        if (current !== generation.current) return;
        setStatus(result.status);
        if (result.status.state === "connected" && result.status.hubOrigin && Date.now() < expiresAt) {
          setReview({ requestId: result.requestId, expiresAt });
        }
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
        setExecutionRemoved(revoke);
      }
    } catch {
      if (current === generation.current) {
        setStatus(null);
        setReview(null);
        setExecutionRemoved(false);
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
  else if (status?.state === "not_connected") label = t("devices.hub.absent");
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
        {registered ? (
          <>
            <SettingsRow
              label={canExecute ? t("devices.hub.execution") : t("devices.hub.presence")}
              hint={executionRemoved ? t("devices.hub.executionRemoved") : undefined}
            />
            {!review && (canDisconnect || (canRevokeExecution && canExecute)) ? (
              <SettingsRow hint={t("devices.hub.reviewRequired")} />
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
