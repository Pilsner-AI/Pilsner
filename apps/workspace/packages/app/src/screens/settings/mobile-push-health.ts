import type { MutableDaemonConfig } from "@getpaseo/protocol/messages";

type Push = NonNullable<MutableDaemonConfig["mobilePush"]>;

const issues: Record<string, string> = {
  adapter_unavailable: "The local delivery adapter is unavailable. Check it on the host.",
  provider_unavailable: "The push provider is unavailable. The host retries eligible alerts automatically.",
  rate_limited: "The push provider is limiting requests. The host retries eligible alerts automatically.",
  invalid_credentials: "The push provider refused the send. Check that the adapter is authorized for the Firebase project in the installed Android build, or for the installed Apple app's APNs topic.",
  invalid_device: "A registration is no longer valid. Retry registration on the affected device.",
  provider_rejected: "The push provider rejected an alert. For Apple devices, check that the APNs topic and sandbox or production endpoint match the installed build.",
  receipt_pending: "A provider receipt is still pending.",
  claim_expired: "An alert exceeded its retry limit.",
};

export function describeDeliveryHealth(push: Push | undefined, connected: boolean): string {
  if (!connected) return "Reconnect to refresh host delivery status.";
  if (!push) return "This host does not report mobile delivery status.";
  if (push.mode === "expo") return "This host uses a retired delivery method. Choose a local adapter instead.";
  if (push.mode === "off") return "This host is not sending mobile alerts. Enable a delivery method to receive them.";
  const status = push.status;
  if (!status) return "Delivery status unavailable. Refresh to try again.";
  if (!status.devices && !status.pending && !status.receipts && !status.accepted && !status.failed && !status.handedOff && !status.lastError)
    return "No devices are registered. Allow notifications on your device and retry registration.";
  const totals = [
    `${status.devices} registered now`, `${status.pending} queued`,
    `${status.receipts} awaiting provider receipt`, `${status.handedOff} handed to adapter`,
    `${status.accepted} accepted by provider`, `${status.failed} failed`,
  ].join(" · ");
  const recent = status.lastError
    ? " " + (Object.hasOwn(issues, status.lastError) ? issues[status.lastError] : "An alert reported an issue.")
    : "";
  return `${totals}. Adapter handoff and provider acceptance do not confirm device delivery.${recent}`;
}
