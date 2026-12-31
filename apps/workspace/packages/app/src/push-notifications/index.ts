import type { PushPermission } from "./internal/health";
import type { RevokePushNotificationsInput, StartPushNotificationsInput } from "./internal/types";

export function startPushNotifications(_input: StartPushNotificationsInput): () => void {
  return () => undefined;
}

export async function revokePushNotifications(_input: RevokePushNotificationsInput): Promise<void> {
  // Push notifications are native-only.
}

export async function readPushPermission(): Promise<PushPermission> { return "unsupported"; }
export async function requestPushPermission(): Promise<PushPermission> { return "unsupported"; }
