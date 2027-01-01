import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import type { MutableDaemonConfig } from "@getpaseo/protocol/messages";
import {
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
} from "@/components/settings";
import { Button } from "@/components/ui/button";
import { daemonConfigQueryKey } from "@/data/daemon-config";
import { useDaemonConfig } from "@/hooks/use-daemon-config";
import { useHostRuntimeIsConnected } from "@/runtime/host-runtime";
import { openExternalUrl } from "@/utils/open-external-url";
import { describeDeliveryHealth } from "./mobile-push-health";

type Push = NonNullable<MutableDaemonConfig["mobilePush"]>;
type Method = "off" | "socket" | "receipts";
const choices = [
  { label: "Off", value: "off" },
  { label: "Local adapter", value: "socket" },
] as const;
const receiptsChoice = { label: "Local adapter with receipts", value: "receipts" } as const;
const adapterGuide = "https://github.com/Pilsner-AI/Pilsner/blob/main/docs/mobile-push-adapter.md";

function selectedMethod(push?: Push): Method {
  if (push?.mode !== "socket") return "off";
  return push.providerReceipts ? "receipts" : "socket";
}

export function MobilePushSection({ serverId }: { serverId: string }) {
  const query = useQueryClient();
  const connected = useHostRuntimeIsConnected(serverId);
  const { config, patchConfig } = useDaemonConfig(serverId);
  const push = config?.mobilePush;
  const [guideError, setGuideError] = useState(false);
  async function openGuide() {
    setGuideError(false);
    try {
      await openExternalUrl(adapterGuide);
    } catch {
      setGuideError(true);
    }
  }
  const change = useMutation({
    mutationFn: async (method: Method) => {
      if (!push || selectedMethod(push) === method) return;
      if (method === "receipts" && push.providerReceipts === undefined) {
        throw new Error("This host does not support provider receipts.");
      }
      const result = await patchConfig({ mobilePush: {
        mode: method === "off" ? "off" : "socket",
        ...(method !== "off" && push.providerReceipts !== undefined
          ? { providerReceipts: method === "receipts" } : {}),
      } });
      if (!result?.mobilePush || selectedMethod(result.mobilePush) !== method ||
          result.mobilePush.mode === "expo")
        throw new Error("Could not confirm the new delivery method.");
    },
  });
  const refresh = useMutation({
    mutationFn: () =>
      query.refetchQueries(
        { queryKey: daemonConfigQueryKey(serverId), exact: true },
        { throwOnError: true }
      ),
  });
  if (!push && connected) return null;
  return (
    <SettingsSection title="Mobile notifications">
      <SettingsCard>
        {push ? <SettingsSelect<Method>
          label="Delivery method"
          hint={push.providerReceipts
            ? "The adapter reports acceptance by Apple or Google for each device. Changing methods clears queued alerts."
            : "The local adapter needs APNs or FCM configured by your host operator. Changing methods clears queued alerts."}
          value={selectedMethod(push)}
          options={push.providerReceipts === undefined ? [...choices] : [...choices, receiptsChoice]}
          onValueChange={(mode) => change.mutate(mode)}
          disabled={!connected || change.isPending || refresh.isPending}
          error={change.isError ? "Could not change the host delivery method." : undefined}
          testID="host-mobile-push-method"
        /> : null}
        {push ? (
          <SettingsRow
            label="Adapter setup"
            hint="Run the adapter on the host with a sender authorized for the installed app. Changing the delivery method here does not start or configure the adapter."
            error={guideError ? "Could not open the setup guide." : undefined}
          >
            <Button variant="outline" onPress={() => void openGuide()}>
              Open setup guide
            </Button>
          </SettingsRow>
        ) : null}
        <SettingsRow
          label="Host delivery: last 24 hours"
          hint={describeDeliveryHealth(push, connected)}
          error={refresh.isError ? "Could not refresh host delivery status." : undefined}
        >
          <Button
            variant="outline"
            onPress={() => refresh.mutate()}
            disabled={!connected || change.isPending || refresh.isPending}
          >
            {refresh.isPending ? "Refreshing…" : "Refresh"}
          </Button>
        </SettingsRow>
      </SettingsCard>
    </SettingsSection>
  );
}
