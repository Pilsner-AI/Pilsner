// Modified for Pilsner: negotiate workflow review push and revoke muted devices.
import { parseServerInfoStatusPayload } from "@getpaseo/protocol/messages";
import {
  DEFAULT_NOTIFICATION_PREFERENCES,
  normalizeNotificationPreferences,
  notificationPreferencesForPushRegistration,
  type NotificationPreferences,
} from "@getpaseo/protocol/notification-preferences";
import type { QueryClient } from "@tanstack/react-query";
import { queryClient as appQueryClient } from "@/data/query-client";
import {
  APP_SETTINGS_QUERY_KEY,
  loadAppSettingsFromStorage as loadAppSettingsFromStoragePure,
  type AppSettings,
  type SettingsDeps,
} from "@/hooks/use-settings/storage";
import {
  MAX_HELD_PUSH_TOKENS,
  type PushTokenService,
  type RevokePushNotificationsInput,
  type StartPushNotificationsInput,
  type TokenResolution,
} from "./types";

import { trackPushRegistration } from "./health";

const REGISTRATION_RENEWAL_MS = 12 * 60 * 60 * 1000;
const activeSubscriptions = new Map<string, () => void>();
const registrationQueue = new Map<string, Promise<void>>();

function serializeRegistration(serverId: string, task: () => Promise<void>): Promise<void> {
  const previous = registrationQueue.get(serverId);
  const job = previous ? previous.catch(() => {}).then(task) : task();
  registrationQueue.set(serverId, job);
  return job.finally(() => {
    if (registrationQueue.get(serverId) === job) registrationQueue.delete(serverId);
  });
}

async function loadInitialAppSettings(settingsDeps?: SettingsDeps): Promise<AppSettings> {
  if (settingsDeps) return loadAppSettingsFromStoragePure(settingsDeps);
  const { loadAppSettingsFromStorage } = await import("@/hooks/use-settings");
  return loadAppSettingsFromStorage();
}

function readCachedPreferences(queryClient: QueryClient): NotificationPreferences | null {
  const cached = queryClient.getQueryData<AppSettings>(APP_SETTINGS_QUERY_KEY);
  return cached ? normalizeNotificationPreferences(cached.notifications) : null;
}

function reportFailure(): void {
  console.warn("[PushNotifications] Could not update push registration");
}

export function startSubscription(input: StartPushNotificationsInput, service?: PushTokenService): () => void {
  const { client, serverId } = input;
  activeSubscriptions.get(serverId)?.();
  const queryClient = input.queryClient ?? appQueryClient;
  const initialCached = readCachedPreferences(queryClient);
  let preferences: NotificationPreferences = initialCached ?? DEFAULT_NOTIFICATION_PREFERENCES;
  let preferencesReady = initialCached !== null;
  let stopped = false;
  let connected = client.isConnected;
  let socketEpoch = 0;
  let resolutionEpoch = 0;
  let preferenceEpoch = 0;
  let target: TokenResolution | undefined;
  let lastRegistration: { token: string; preferences: string; sentAt: number } | undefined;
  let queuedRefresh: { event?: unknown; canPrompt: boolean } | undefined;
  let resolutionWorker: object | undefined;
  let reconciling = false;
  let dirty = false;

  const health = trackPushRegistration(serverId, connected ? "checking" : "offline", (action) => {
    if (!preferencesReady || !connected || !client.isConnected) return;
    if (action === "remove" ? !shouldRemoveRegistration() : !preferences.enabled) return;
    lastRegistration = undefined;
    refresh();
  });

  const supportsNativeTokens = () => !service?.requiresNativeHost ||
    client.getLastServerInfoMessage()?.features?.pilsnerNativePushTokens === true;
  const supportsRevocation = () => client.getLastServerInfoMessage()?.features?.pushTokenRevocation === true;
  // COMPAT(pushNotificationPreferences): added in v0.18.0, remove gate after 2027-06-01.
  const supportsPreferences = () => client.getLastServerInfoMessage()?.features?.pushNotificationPreferences === true;
  const supportsWorkflowReviewPush = () =>
    client.getLastServerInfoMessage()?.features?.pilsnerWorkflowReviewPush === true;
  const muteByRevoking = () =>
    service?.requiresNativeHost === true && preferencesReady && !preferences.enabled && supportsRevocation();
  const shouldRemoveRegistration = () => muteByRevoking() || target?.kind === "denied";

  async function reconcile() {
    if (stopped || !connected || !client.isConnected) return;
    const chosen = target;
    const shouldRemove = shouldRemoveRegistration();
    const epoch = socketEpoch;
    const resolution = resolutionEpoch;
    const preference = preferenceEpoch;
    const current = () => !stopped && connected && client.isConnected &&
      socketEpoch === epoch && resolutionEpoch === resolution && preferenceEpoch === preference;
    const revoke = supportsRevocation();
    if (shouldRemove) {
      lastRegistration = undefined;
      try {
        const held = revoke && service ? await service.readHeld(serverId) : [];
        if (!current()) return;
        const revokeable = supportsNativeTokens() ? held : held.filter(isLegacyHostedToken);
        for (const token of revokeable) {
          if (!current()) return;
          await client.unregisterPushToken(token);
        }
        if (current() && revokeable.length) {
          await service?.writeHeld(serverId, held.filter((token) => !revokeable.includes(token)));
        }
        if (current()) health.set("not_registered");
      } catch {
        if (current()) {
          health.set("removal_failed");
          reportFailure();
        }
      }
      return;
    }

    if (chosen?.kind !== "granted" || !preferencesReady) return;
    if (!preferences.enabled && !supportsPreferences()) {
      health.set("not_registered");
      return;
    }
    const wirePreferences = supportsPreferences()
      ? notificationPreferencesForPushRegistration(preferences, supportsWorkflowReviewPush())
      : undefined;
    const signature = wirePreferences ? JSON.stringify(wirePreferences) : "legacy";
    // Do not read storage again for a preference/status event that has no wire effect.
    if (lastRegistration?.token === chosen.token && lastRegistration.preferences === signature &&
        Date.now() - lastRegistration.sentAt < REGISTRATION_RENEWAL_MS) { health.set("sent"); return; }
    const held = service ? await service.readHeld(serverId) : [];
    if (!current()) return;

    const token = chosen.token;
    // The old token must be acknowledged as removed, or proven on the same
    // legacy socket immediately before the replacement. Rotation is never blind.
    const otherTokens = held.filter((prior) => prior !== token);
    let proofs = held;
    if (revoke && otherTokens.length) {
      for (const prior of otherTokens) {
        if (!current()) return;
        await client.unregisterPushToken(prior);
      }
      if (!current()) return;
      proofs = held.includes(token) ? [token] : [];
    }
    const nextProofs = proofs.includes(token) ? proofs : [...proofs, token];
    if (nextProofs.length > MAX_HELD_PUSH_TOKENS) { health.set("failed"); return; }
    if (service && nextProofs !== held) {
      // Registration has no wire ACK. Save its token before sending while
      // retaining any prior proof that the host did not acknowledge removing.
      await service.writeHeld(serverId, nextProofs);
    }
    if (!current()) return;
    const send = (value: string) => {
      if (wirePreferences) client.registerPushToken(value, wirePreferences);
      else client.registerPushToken(value);
    };
    if (!revoke && lastRegistration?.token !== token) {
      for (const prior of otherTokens) {
        if (!current()) return;
        send(prior);
      }
    }
    if (!current()) return;
    send(token);
    lastRegistration = { token, preferences: signature, sentAt: Date.now() };
    health.set("sent");
  }

  function scheduleReconcile(): void {
    if (stopped) return;
    dirty = true;
    if (reconciling) return;
    reconciling = true;
    const work = async () => {
      try {
        while (dirty && !stopped) {
          dirty = false;
          try {
            await (service ? serializeRegistration(serverId, reconcile) : reconcile());
          } catch {
            if (!stopped) {
              health.set(connected ? "failed" : "offline");
              reportFailure();
            }
          }
        }
      } finally {
        reconciling = false;
      }
    };
    void work();
  }

  function releaseTokenLookup(): void {
    // Native token calls cannot be cancelled. Their old epochs prevent late
    // results from taking effect; a future opt-in must get a fresh worker.
    queuedRefresh = undefined;
    resolutionWorker = undefined;
  }

  function refresh(event?: unknown, canPrompt = false): void {
    if (stopped) return;
    // Foreground and token changes also invalidate an in-flight resolution;
    // coalesce them and do not act on the older result.
    resolutionEpoch += 1;
    target = undefined;
    if (connected) health.set("checking");
    if (muteByRevoking()) {
      // An unavailable or stalled APNs/FCM lookup must not hold off revocation.
      releaseTokenLookup();
      scheduleReconcile();
      return;
    }
    queuedRefresh = { event, canPrompt: canPrompt || queuedRefresh?.canPrompt === true };
    if (resolutionWorker) {
      // Firebase/APNs token lookup can still be pending after returning from system settings.
      // Check for a definitive denial without waiting for that earlier lookup.
      if (!queuedRefresh.canPrompt && service?.isExplicitlyDenied) {
        const epoch = resolutionEpoch;
        void service.isExplicitlyDenied().then((denied) => {
          if (!denied || stopped || epoch !== resolutionEpoch) return;
          // A completed refresh read OS permission after the passive probe began.
          if (target?.kind === "granted" || target?.kind === "denied") return;
          resolutionEpoch += 1;
          releaseTokenLookup();
          target = { kind: "denied" };
          scheduleReconcile();
        }).catch(() => { /* The normal token resolution path still handles a failed probe. */ });
      }
      return;
    }
    const worker = {};
    resolutionWorker = worker;
    const work = async () => {
      try {
        while (resolutionWorker === worker && queuedRefresh && !stopped) {
          const next = queuedRefresh;
          queuedRefresh = undefined;
          const epoch = resolutionEpoch;
          try {
            const result: TokenResolution | undefined = !supportsNativeTokens()
              ? { kind: "denied" }
              : input.resolveToken
              ? await input.resolveToken(serverId).then((token): TokenResolution =>
                  token ? { kind: "granted", token } : { kind: "denied" })
              : await service?.resolve(next);
            if (stopped || epoch !== resolutionEpoch) continue;
            target = result;
            if (!result || result.kind === "unavailable") health.set(connected ? "failed" : "offline");
            scheduleReconcile();
          } catch {
            if (!stopped && epoch === resolutionEpoch) {
              health.set(connected ? "failed" : "offline");
              reportFailure();
            }
          }
        }
      } finally {
        if (resolutionWorker === worker) resolutionWorker = undefined;
      }
    };
    void work();
  }

  const readFeatures = () =>
    [supportsPreferences(), supportsRevocation(), supportsNativeTokens(), supportsWorkflowReviewPush()] as const;
  let features = readFeatures();
  const unsubscribeConnection = client.subscribeConnectionStatus((state) => {
    const nextConnected = state.status === "connected";
    if (nextConnected === connected) return;
    connected = nextConnected;
    socketEpoch += 1;
    lastRegistration = undefined;
    health.set(connected ? "checking" : "offline");
    if (connected) {
      if (service) refresh();
      else scheduleReconcile();
    }
  });
  const unsubscribeStatus = client.on?.("status", (message) => {
    if (message.type !== "status" || !parseServerInfoStatusPayload(message.payload)) return;
    const next = readFeatures();
    if (features.every((value, i) => value === next[i])) return;
    const nativeChanged = features[2] !== next[2];
    const mutedCapabilityChanged = !preferences.enabled && features[1] !== next[1];
    features = next;
    preferenceEpoch += 1;
    if (nativeChanged || mutedCapabilityChanged) refresh();
    else scheduleReconcile();
  });
  const unsubscribeQueryCache = queryClient.getQueryCache().subscribe((event) => {
    if (event.query.queryKey[0] !== APP_SETTINGS_QUERY_KEY[0]) return;
    const cached = readCachedPreferences(queryClient);
    if (!cached) return;
    const wasMuted = muteByRevoking();
    preferences = cached;
    preferencesReady = true;
    // Discard a stale opt-in while the device token or revocation is in flight.
    preferenceEpoch += 1;
    if (wasMuted !== muteByRevoking()) refresh();
    else scheduleReconcile();
  });
  const unsubscribeRefresh = service?.subscribe((event) => refresh(event));

  function stop(): void {
    if (stopped) return;
    stopped = true;
    health.close();
    unsubscribeConnection();
    unsubscribeStatus?.();
    unsubscribeQueryCache();
    unsubscribeRefresh?.();
    if (activeSubscriptions.get(serverId) === stop) activeSubscriptions.delete(serverId);
  }
  activeSubscriptions.set(serverId, stop);

  if (!preferencesReady) {
    void loadInitialAppSettings(input.settingsDeps).then((loaded) => {
      if (stopped) return;
      preferences = readCachedPreferences(queryClient) ?? normalizeNotificationPreferences(loaded.notifications);
      preferencesReady = true;
      if (muteByRevoking()) refresh();
      else scheduleReconcile();
    }).catch(() => {
      if (stopped) return;
      preferencesReady = true;
      scheduleReconcile();
    });
  }
  refresh();
  return stop;
}

const isLegacyHostedToken = (token: string) => /^(?:Expo|Exponent)PushToken\[/.test(token);

export async function revokeSubscription(input: RevokePushNotificationsInput, service: PushTokenService): Promise<void> {
  const { client, serverId, discardHeld } = input;
  activeSubscriptions.get(serverId)?.();
  await serializeRegistration(serverId, async () => {
    try {
      if (!client?.isConnected || client.getLastServerInfoMessage()?.features?.pushTokenRevocation !== true) return;
      const held = await service.readHeld(serverId);
      const revokeable = !service.requiresNativeHost ||
        client.getLastServerInfoMessage()?.features?.pilsnerNativePushTokens === true
        ? held : held.filter(isLegacyHostedToken);
      for (const token of revokeable) {
        if (!client.isConnected) return;
        await client.unregisterPushToken(token);
      }
      if (revokeable.length && !discardHeld) {
        await service.writeHeld(serverId, held.filter((token) => !revokeable.includes(token)));
      }
    } catch (error) {
      if (!discardHeld) throw error;
      reportFailure();
    } finally {
      // Old-host proofs cannot authorize or be presented to the replacement.
      if (discardHeld) await service.writeHeld(serverId, []);
    }
  });
}
