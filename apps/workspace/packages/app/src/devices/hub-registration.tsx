import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { SettingsCard, SettingsRow, SettingsSection } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { confirmDialog } from "@/utils/confirm-dialog";

type Review = Awaited<ReturnType<DaemonClient["getHubStatus"]>>;

export function HubRegistration({ serverId, canDisconnect }: {
  serverId: string;
  canDisconnect: boolean;
}) {
  const client = useHostRuntimeClient(serverId);
  const { t } = useTranslation();
  const [review, setReview] = useState<Review | null>(null);
  const [pending, setPending] = useState<"check" | "disconnect" | null>(null);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  const status = review?.status;
  const origin = status?.hubOrigin;
  const registered = status?.state === "connected" && !!origin;

  useEffect(() => {
    setReview(null);
    setPending(null);
    setFailed(false);
    return () => { generation.current++; };
  }, [client, canDisconnect]);

  useEffect(() => {
    if (!registered) return;
    // Expire the action with the server's one-use review. Do not silently reselect a worker.
    const timer = setTimeout(() => setReview(null), 30_000);
    return () => clearTimeout(timer);
  }, [registered, review]);

  async function run(action: "check" | "disconnect") {
    if (!client || pending) return;
    const current = ++generation.current;
    setPending(action);
    setFailed(false);
    try {
      if (action === "check") {
        const result = await client.getHubStatus();
        if (current === generation.current) setReview(result);
      } else if (canDisconnect && registered && review) {
        const accepted = await confirmDialog({
          title: t("devices.hub.confirmTitle"),
          message: t("devices.hub.confirmMessage", { origin }),
          cancelLabel: t("common.actions.cancel"),
          confirmLabel: t("devices.hub.disconnect"),
          destructive: true,
        });
        if (!accepted || current !== generation.current) return;
        const result = await client.disconnectHub(false, review.requestId);
        if (current === generation.current) setReview(result);
      }
    } catch {
      if (current === generation.current) {
        setReview(null);
        setFailed(true);
      }
    } finally {
      if (current === generation.current) setPending(null);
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
          <SettingsRow label={status.permissions.includes("hub.execute")
            ? t("devices.hub.execution") : t("devices.hub.presence")}>
            {canDisconnect ? (
              <Button
                testID="hub-registration-disconnect"
                disabled={!client || !!pending}
                loading={pending === "disconnect"}
                onPress={() => void run("disconnect")}
              >
                {t("devices.hub.disconnect")}
              </Button>
            ) : null}
          </SettingsRow>
        ) : null}
      </SettingsCard>
    </SettingsSection>
  );
}
