import { nativePushTokenService } from "./internal/native-token";
import { revokeSubscription, startSubscription } from "./internal/subscriptions";
import type { RevokePushNotificationsInput, StartPushNotificationsInput } from "./internal/types";

export function startPushNotifications(input: StartPushNotificationsInput): () => void {
  return startSubscription(input, nativePushTokenService);
}

export function revokePushNotifications(input: RevokePushNotificationsInput): Promise<void> {
  return revokeSubscription(input, nativePushTokenService).catch(() => {
    console.warn("[PushNotifications] Could not remove push registration");
    if (input.discardHeld) throw new Error("Could not clear the old push registration");
  });
}

export { readPushPermission, requestPushPermission } from "./internal/native-token";
