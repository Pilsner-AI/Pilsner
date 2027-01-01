// Modified for Pilsner: native device tokens only; no automatic reprompt after denial.
import AsyncStorage from "@react-native-async-storage/async-storage";
import Constants from "expo-constants";
import { requireOptionalNativeModule } from "expo-modules-core";
import * as Notifications from "expo-notifications";
import { AppState, Platform } from "react-native";
import { z } from "zod";
import type { PushPermission } from "./health";
import { MAX_HELD_PUSH_TOKENS, type PushTokenService } from "./types";

const STORAGE_PREFIX = "@pilsner:expo-push-token:";
const LegacyPushTokenSchema = z.string().trim().regex(/^(?:Expo|Exponent)PushToken\[[A-Za-z0-9_-]{1,240}\]$/);

const ApnsToken = z.string().regex(/^[a-f0-9]{64,512}$/).refine((token) => token.length % 2 === 0);
const FcmToken = z.string().regex(/^[A-Za-z0-9_:-]{1,4096}$/);
const CachedPushToken = z.union([
  LegacyPushTokenSchema,
  z.string().refine((token) =>
    token.startsWith("apns:") ? ApnsToken.safeParse(token.slice(5)).success :
      token.startsWith("fcm:") && FcmToken.safeParse(token.slice(4)).success),
]);
const HeldPushTokensSchema = z.array(CachedPushToken).max(MAX_HELD_PUSH_TOKENS);
const ANDROID_DENIED_KEY = "@pilsner:android-notification-denied";
let androidDenied = false;
let requestingPermission: Promise<boolean> | undefined;
let permissionPromptEpoch = 0;

function supportsNotifications(): boolean {
  return (Platform.OS === "ios" || Platform.OS === "android") &&
    Constants.expoConfig?.extra?.fdroidBuild !== true;
}

function missingFirebaseConfiguration(): boolean {
  if (Platform.OS !== "android") return false;
  try {
    return requireOptionalNativeModule<{
      hasFirebaseConfiguration(): boolean | null;
    }>("PilsnerAndroidPush")?.hasFirebaseConfiguration() === false;
  } catch {
    return false;
  }
}

function platformToken(result: unknown): string | null {
  if (!result || typeof result !== "object" || !("type" in result) || !("data" in result) ||
      typeof result.data !== "string" || result.type !== Platform.OS) return null;
  if (result.type === "ios") {
    const token = ApnsToken.safeParse(result.data.toLowerCase());
    return token.success ? "apns:" + token.data : null;
  }
  if (result.type === "android") {
    const token = FcmToken.safeParse(result.data);
    return token.success ? "fcm:" + token.data : null;
  }
  return null;
}

async function canOfferPermission(status: string, canAskAgain: boolean): Promise<boolean> {
  if (!canAskAgain) return false;
  if (status === Notifications.PermissionStatus.UNDETERMINED) return true;
  // Expo already reports "denied" before the first Android 13+ prompt.
  if (Platform.OS !== "android" || status !== Notifications.PermissionStatus.DENIED) return false;
  return !androidDenied && (await AsyncStorage.getItem(ANDROID_DENIED_KEY).catch(() => null)) !== "1";
}

async function ensurePushPermission(canPrompt: boolean): Promise<boolean> {
  if (requestingPermission) return requestingPermission;
  const existing = await Notifications.getPermissionsAsync();
  if (existing.status === Notifications.PermissionStatus.GRANTED) return true;
  if (!canPrompt || !(await canOfferPermission(existing.status, existing.canAskAgain))) {
    return false;
  }
  // Multiple connected hosts share one native permission prompt.
  if (!requestingPermission) {
    permissionPromptEpoch += 1;
    requestingPermission = Notifications.requestPermissionsAsync()
      .then(async (requested) => {
        const granted = requested.status === Notifications.PermissionStatus.GRANTED;
        if (Platform.OS === "android" && !granted) {
          androidDenied = true;
          await AsyncStorage.setItem(ANDROID_DENIED_KEY, "1").catch(() => {});
        }
        return granted;
      })
      .finally(() => { requestingPermission = undefined; });
  }
  return requestingPermission;
}

export async function readPushPermission(): Promise<PushPermission> {
  if (!supportsNotifications()) return "unsupported";
  if (missingFirebaseConfiguration()) return "unconfigured";
  try {
    const current = await Notifications.getPermissionsAsync();
    if (current.status === Notifications.PermissionStatus.GRANTED) return "allowed";
    return await canOfferPermission(current.status, current.canAskAgain) ? "ask" : "blocked";
  } catch { return "unavailable"; }
}

export async function requestPushPermission(): Promise<PushPermission> {
  if (await readPushPermission() !== "ask") return readPushPermission();
  if (Platform.OS === "android") {
    await Notifications.setNotificationChannelAsync("default", {
      name: "default",
      importance: Notifications.AndroidImportance.DEFAULT,
    });
  }
  await ensurePushPermission(true);
  return readPushPermission();
}

export const nativePushTokenService: PushTokenService = {
  requiresNativeHost: true,
  async isExplicitlyDenied() {
    if (!supportsNotifications() || missingFirebaseConfiguration()) return true;
    if (requestingPermission) return false;
    const epoch = permissionPromptEpoch;
    const { status } = await Notifications.getPermissionsAsync();
    return epoch === permissionPromptEpoch && !requestingPermission &&
      status !== Notifications.PermissionStatus.GRANTED;
  },
  async resolve({ event, canPrompt }) {
    if (!supportsNotifications()) return { kind: "denied" };
    // A build without Firebase cannot use old registrations either.
    if (missingFirebaseConfiguration()) return { kind: "denied" };
    if (Platform.OS === "android") {
      await Notifications.setNotificationChannelAsync("default", {
        name: "default",
        importance: Notifications.AndroidImportance.DEFAULT,
      });
    }
    if (!(await ensurePushPermission(canPrompt))) return { kind: "denied" };
    // The listener already carries the new native token. Asking the native
    // module again here would emit another listener event on some versions.
    const token = platformToken(event ?? await Notifications.getDevicePushTokenAsync());
    return token ? { kind: "granted", token } : { kind: "unavailable" };
  },

  subscribe(refresh) {
    if (!supportsNotifications()) return () => {};
    // The F-Droid notification backend does not expose native token events.
    const nativeToken = Notifications.addPushTokenListener?.((event) => refresh(event));
    let previous = AppState.currentState;
    const appState = AppState.addEventListener("change", (state) => {
      const wasActive = previous === "active";
      previous = state;
      if (state === "active" && !wasActive) refresh();
    });
    return () => {
      nativeToken?.remove();
      appState.remove();
    };
  },

  async readHeld(serverId) {
    const raw = await AsyncStorage.getItem(STORAGE_PREFIX + serverId);
    if (!raw) return [];
    const legacy = CachedPushToken.safeParse(raw);
    if (legacy.success) return [legacy.data];
    const parsed = HeldPushTokensSchema.safeParse(JSON.parse(raw));
    if (!parsed.success) throw new Error("Invalid push registration cache");
    return [...new Set(parsed.data)];
  },

  async writeHeld(serverId, tokens) {
    const key = STORAGE_PREFIX + serverId;
    if (tokens.length === 0) await AsyncStorage.removeItem(key);
    else if (tokens.length === 1) await AsyncStorage.setItem(key, tokens[0]);
    else await AsyncStorage.setItem(key, JSON.stringify(tokens));
  },
};
