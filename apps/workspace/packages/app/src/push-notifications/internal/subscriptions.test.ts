// Modified for Pilsner: exercise live changes to workflow review push support.
import { QueryClient } from "@tanstack/react-query";
import {
  DEFAULT_NOTIFICATION_PREFERENCES,
  type NotificationPreferences,
  type NotificationPreferencesInput,
} from "@getpaseo/protocol/notification-preferences";
import type { ServerInfoStatusPayload, SessionOutboundMessage } from "@getpaseo/protocol/messages";
import type { ConnectionState } from "@getpaseo/client/internal/daemon-client";
import { describe, expect, it, vi } from "vitest";
import { createFakeDesktopBridge, createInMemoryKeyValueStorage } from "@/hooks/use-settings/fakes";
import {
  APP_SETTINGS_QUERY_KEY,
  DEFAULT_CLIENT_SETTINGS,
  saveAppSettings,
  type AppSettings,
  type SettingsDeps,
} from "@/hooks/use-settings/storage";
import { revokeSubscription, startSubscription } from "./subscriptions";
import { getPushRegistrationHealth, retryPushRemoval } from "./health";
import type { PushNotificationClient, PushTokenService, TokenResolution } from "./types";

function createFakePushClient(options?: {
  isConnected?: boolean;
  pushNotificationPreferences?: boolean;
  pushTokenRevocation?: boolean;
  pilsnerNativePushTokens?: boolean;
  pilsnerWorkflowReviewPush?: boolean;
  unregister?: (token: string) => Promise<void>;
}) {
  let connected = options?.isConnected ?? true;
  let serverInfo: ServerInfoStatusPayload = {
    status: "server_info",
    serverId: "srv-test",
    hostname: "test-host",
    version: "0.18.0",
    features: {
      pushNotificationPreferences: options?.pushNotificationPreferences,
      pushTokenRevocation: options?.pushTokenRevocation,
      pilsnerNativePushTokens: options?.pilsnerNativePushTokens,
      pilsnerWorkflowReviewPush: options?.pilsnerWorkflowReviewPush,
    },
  };

  const connectionListeners = new Set<(state: ConnectionState) => void>();
  const statusListeners = new Set<(message: SessionOutboundMessage) => void>();
  const registrations: Array<{
    token: string;
    preferencesProvided: boolean;
    preferences: NotificationPreferencesInput | undefined;
  }> = [];

  const revocations: string[] = [];
  const client: PushNotificationClient = {
    get isConnected() {
      return connected;
    },
    registerPushToken(token: string, preferences?: NotificationPreferencesInput) {
      registrations.push({
        token,
        preferencesProvided: arguments.length >= 2 && preferences !== undefined,
        preferences,
      });
    },
    async unregisterPushToken(token) {
      revocations.push(token);
      await options?.unregister?.(token);
    },
    getLastServerInfoMessage() {
      return serverInfo;
    },
    subscribeConnectionStatus(listener: (state: ConnectionState) => void) {
      connectionListeners.add(listener);
      return () => {
        connectionListeners.delete(listener);
      };
    },
    on(type: "status", handler: (message: SessionOutboundMessage) => void) {
      if (type === "status") {
        statusListeners.add(handler);
      }
      return () => {
        statusListeners.delete(handler);
      };
    },
  };

  return {
    client,
    registrations,
    revocations,
    setConnected(nextConnected: boolean) {
      connected = nextConnected;
      const state: ConnectionState = nextConnected
        ? { status: "connected" }
        : { status: "disconnected" };
      for (const listener of connectionListeners) {
        listener(state);
      }
    },
    emitServerInfo(nextFeatures?: ServerInfoStatusPayload["features"]) {
      serverInfo = {
        status: "server_info",
        serverId: "srv-test",
        hostname: "test-host",
        version: "0.18.0",
        ...(nextFeatures ? { features: nextFeatures } : {}),
      };
      const message: Extract<SessionOutboundMessage, { type: "status" }> = {
        type: "status",
        payload: serverInfo,
      };
      for (const listener of statusListeners) {
        listener(message);
      }
    },
  };
}

function makeSettingsEnv(initialNotifications?: NotificationPreferences): {
  queryClient: QueryClient;
  settingsDeps: SettingsDeps;
} {
  const queryClient = new QueryClient();
  const settings: AppSettings = {
    ...DEFAULT_CLIENT_SETTINGS,
    ...(initialNotifications ? { notifications: initialNotifications } : {}),
  };
  queryClient.setQueryData<AppSettings>(APP_SETTINGS_QUERY_KEY, settings);
  const settingsDeps: SettingsDeps = {
    storage: createInMemoryKeyValueStorage(),
    desktop: createFakeDesktopBridge(),
  };
  return { queryClient, settingsDeps };
}

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

const PINNED_PREFERENCES: NotificationPreferencesInput = {
  enabled: true,
  events: {
    agentPermission: true,
    agentError: true,
    agentFinished: false,
    terminalNeedsInput: true,
    terminalFinished: false,
  },
  plugins: { enabled: true, muted: [] },
};

describe("startSubscription push notification preferences sync", () => {
  it("sends current notification preferences on connect when pushNotificationPreferences is supported", async () => {
    const fake = createFakePushClient({
      isConnected: true,
      pushNotificationPreferences: true,
    });
    const { queryClient, settingsDeps } = makeSettingsEnv();

    const stop = startSubscription({
      client: fake.client,
      serverId: "srv-test",
      queryClient,
      settingsDeps,
      resolveToken: async () => "ExponentPushToken[device-1]",
    });

    await flushMicrotasks();

    expect(fake.registrations).toEqual([
      {
        token: "ExponentPushToken[device-1]",
        preferencesProvided: true,
        preferences: PINNED_PREFERENCES,
      },
    ]);

    stop();
  });

  it("re-syncs preferences immediately when AppSettings.notifications changes while connected", async () => {
    const fake = createFakePushClient({
      isConnected: true,
      pushNotificationPreferences: true,
      pilsnerWorkflowReviewPush: true,
    });
    const { queryClient, settingsDeps } = makeSettingsEnv();

    const stop = startSubscription({
      client: fake.client,
      serverId: "srv-test",
      queryClient,
      settingsDeps,
      resolveToken: async () => "ExponentPushToken[device-1]",
    });

    await flushMicrotasks();
    expect(fake.registrations.map(({ preferences }) => preferences)).toEqual([
      DEFAULT_NOTIFICATION_PREFERENCES,
    ]);

    const updatedPreferences: NotificationPreferences = {
      ...DEFAULT_NOTIFICATION_PREFERENCES,
      events: {
        ...DEFAULT_NOTIFICATION_PREFERENCES.events,
        agentFinished: true,
        workflowReview: true,
      },
      plugins: {
        enabled: true,
        muted: ["ci-watchdog"],
      },
    };

    await saveAppSettings({
      queryClient,
      deps: settingsDeps,
      updates: { notifications: updatedPreferences },
    });

    expect(fake.registrations).toHaveLength(2);
    expect(fake.registrations[1]).toEqual({
      token: "ExponentPushToken[device-1]",
      preferencesProvided: true,
      preferences: updatedPreferences,
    });

    await saveAppSettings({
      queryClient,
      deps: settingsDeps,
      updates: {
        notifications: {
          ...updatedPreferences,
          events: { ...updatedPreferences.events, workflowReview: false },
        },
      },
    });
    expect(fake.registrations).toHaveLength(3);
    expect(fake.registrations[2]?.preferences).toEqual({
      ...updatedPreferences,
      events: { ...updatedPreferences.events, workflowReview: false },
    });

    stop();
  });

  it("omits preferences against older daemons without pushNotificationPreferences", async () => {
    const fake = createFakePushClient({
      isConnected: true,
      pushNotificationPreferences: undefined,
    });
    const { queryClient, settingsDeps } = makeSettingsEnv();

    const stop = startSubscription({
      client: fake.client,
      serverId: "srv-test",
      queryClient,
      settingsDeps,
      resolveToken: async () => "ExponentPushToken[legacy-device]",
    });

    await flushMicrotasks();

    expect(fake.registrations).toEqual([
      {
        token: "ExponentPushToken[legacy-device]",
        preferencesProvided: false,
        preferences: undefined,
      },
    ]);

    await saveAppSettings({
      queryClient,
      deps: settingsDeps,
      updates: {
        notifications: {
          ...DEFAULT_NOTIFICATION_PREFERENCES,
          enabled: false,
        },
      },
    });

    for (const registration of fake.registrations) {
      expect(registration.preferencesProvided).toBe(false);
      expect(registration.preferences).toBeUndefined();
    }

    stop();
  });

  it("re-syncs preferences on reconnect and when server_info upgrades pushNotificationPreferences", async () => {
    const fake = createFakePushClient({
      isConnected: true,
      pushNotificationPreferences: false,
    });
    const { queryClient, settingsDeps } = makeSettingsEnv();

    const stop = startSubscription({
      client: fake.client,
      serverId: "srv-test",
      queryClient,
      settingsDeps,
      resolveToken: async () => "ExponentPushToken[upgrade-device]",
    });

    await flushMicrotasks();

    expect(fake.registrations).toEqual([
      {
        token: "ExponentPushToken[upgrade-device]",
        preferencesProvided: false,
        preferences: undefined,
      },
    ]);

    fake.emitServerInfo({ pushNotificationPreferences: true });

    expect(fake.registrations).toHaveLength(2);
    expect(fake.registrations[1]).toEqual({
      token: "ExponentPushToken[upgrade-device]",
      preferencesProvided: true,
      preferences: PINNED_PREFERENCES,
    });

    fake.setConnected(false);
    fake.setConnected(true);
    await flushMicrotasks();

    expect(fake.registrations).toHaveLength(3);
    expect(fake.registrations[2]).toEqual({
      token: "ExponentPushToken[upgrade-device]",
      preferencesProvided: true,
      preferences: PINNED_PREFERENCES,
    });

    stop();
  });

  it("syncs the current opt-in after a live grant and omits it after revocation", async () => {
    const fake = createFakePushClient({ pushNotificationPreferences: true });
    const { queryClient, settingsDeps } = makeSettingsEnv();
    const stop = startSubscription({
      queryClient,
      settingsDeps,
      client: fake.client,
      serverId: "srv-test",
      resolveToken: async () => "fcm:workflow-device",
    });
    await flushMicrotasks();
    expect(fake.registrations.map(({ preferences }) => preferences)).toEqual([PINNED_PREFERENCES]);

    const optedIn = {
      ...DEFAULT_NOTIFICATION_PREFERENCES,
      events: { ...DEFAULT_NOTIFICATION_PREFERENCES.events, workflowReview: true },
    };
    await saveAppSettings({ queryClient, deps: settingsDeps, updates: { notifications: optedIn } });
    expect(fake.registrations).toHaveLength(1);

    fake.emitServerInfo({ pushNotificationPreferences: true, pilsnerWorkflowReviewPush: true });
    await flushMicrotasks();
    expect(fake.registrations.at(-1)?.preferences).toEqual(optedIn);

    fake.emitServerInfo({ pushNotificationPreferences: true, pilsnerWorkflowReviewPush: false });
    await flushMicrotasks();
    expect(fake.registrations.map(({ preferences }) => preferences)).toEqual([
      PINNED_PREFERENCES,
      optedIn,
      PINNED_PREFERENCES,
    ]);
    stop();
  });
});

const OLD = "ExpoPushToken[old]";
const NEW = "ExpoPushToken[new]";
const LATEST = "ExpoPushToken[latest]";

function nextResolution<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => { resolve = settle; });
  return { promise, resolve };
}

function deviceService(initialHeld: string[] = []) {
  let target: TokenResolution = { kind: "granted", token: OLD };
  let held = [...initialHeld];
  const listeners = new Set<(event?: unknown) => void>();
  const service: PushTokenService = {
    resolve: vi.fn(async () => target),
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async readHeld() { return [...held]; },
    async writeHeld(_serverId, tokens) { held = [...tokens]; },
  };
  return {
    service,
    held: () => held,
    listeners,
    setTarget(next: TokenResolution) { target = next; },
    refresh(event?: unknown) {
      for (const listener of listeners) listener(event);
    },
  };
}

function begin(fake: ReturnType<typeof createFakePushClient>, device: ReturnType<typeof deviceService>) {
  return startSubscription({ ...makeSettingsEnv(), client: fake.client, serverId: "srv-test" }, device.service);
}

describe("device push registration lifecycle", () => {
  it("never presents the old proof to a replacement after the old host refuses removal", async () => {
    const logger = vi.spyOn(console, "warn").mockImplementation(() => {});
    const device = deviceService([OLD]);
    const original = createFakePushClient({
      pushTokenRevocation: true, unregister: async () => { throw new Error(OLD); },
    });
    const fresh = createFakePushClient();
    try {
      await revokeSubscription({ client: original.client, serverId: "srv-test", discardHeld: true }, device.service);
      expect(original.revocations).toEqual([OLD]);
      expect(device.held()).toEqual([]);
      expect(logger.mock.calls.flat().join(" ")).not.toContain(OLD);
      device.setTarget({ kind: "granted", token: NEW });
      const stop = begin(fresh, device);
      try {
        await vi.waitFor(() => expect(fresh.registrations.map(({ token }) => token)).toEqual([NEW]));
      } finally {
        stop();
      }
    } finally {
      logger.mockRestore();
    }
  });

  it("blocks identity replacement if an old proof cannot be erased locally", async () => {
    const device = deviceService([OLD]);
    const fail = vi.spyOn(device.service, "writeHeld").mockRejectedValue(new Error("fixture storage failure"));
    await expect(revokeSubscription({ client: null, serverId: "srv-test", discardHeld: true }, device.service))
      .rejects.toThrow("fixture storage failure");
    expect(fail).toHaveBeenCalledWith("srv-test", []);
    expect(device.held()).toEqual([OLD]);
  });

  it.each(["apns:" + "a".repeat(64), "fcm:synthetic-device"])(
    "revokes a muted device while native token resolution is still pending (%s)",
    async (token) => {
      const query = nextResolution<TokenResolution>();
      const ack = nextResolution<void>();
      const fake = createFakePushClient({
        pushNotificationPreferences: true, pushTokenRevocation: true, pilsnerNativePushTokens: true,
        unregister: () => ack.promise,
      });
      const device = deviceService([token]);
      device.service.requiresNativeHost = true;
      vi.mocked(device.service.resolve).mockReturnValueOnce(query.promise);
      const env = makeSettingsEnv();
      const stop = startSubscription({ ...env, client: fake.client, serverId: "srv-test" }, device.service);
      try {
        expect(device.service.resolve).toHaveBeenCalledTimes(1);
        await saveAppSettings({
          queryClient: env.queryClient, deps: env.settingsDeps,
          updates: { notifications: { ...DEFAULT_NOTIFICATION_PREFERENCES, enabled: false } },
        });
        await vi.waitFor(() => expect(fake.revocations).toEqual([token]));
        expect(device.held()).toEqual([token]);
        ack.resolve();
        await vi.waitFor(() => expect(device.held()).toEqual([]));
        expect(fake.registrations).toEqual([]);

        device.setTarget({ kind: "granted", token });
        await saveAppSettings({
          queryClient: env.queryClient, deps: env.settingsDeps,
          updates: { notifications: DEFAULT_NOTIFICATION_PREFERENCES },
        });
        await vi.waitFor(() => expect(fake.registrations.map((registration) => registration.token)).toEqual([token]));
        query.resolve({ kind: "denied" });
        await flushMicrotasks();
        expect(fake.revocations).toEqual([token]);
        expect(device.held()).toEqual([token]);
      } finally {
        stop();
      }
    },
  );

  it.each(["reconnect", "settings"])("retries an unacknowledged mute via %s without querying the native token", async (method) => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const token = "fcm:stored";
    const fake = createFakePushClient({
      isConnected: false, pushTokenRevocation: true, pilsnerNativePushTokens: true,
      unregister: vi.fn().mockRejectedValueOnce(new Error(token)).mockResolvedValue(undefined),
    });
    const device = deviceService([token]);
    device.service.requiresNativeHost = true;
    device.setTarget({ kind: "unavailable" });
    const stop = startSubscription({
      ...makeSettingsEnv({ ...DEFAULT_NOTIFICATION_PREFERENCES, enabled: false }),
      client: fake.client, serverId: "srv-test",
    }, device.service);
    try {
      expect(fake.revocations).toEqual([]);
      fake.setConnected(true);
      await vi.waitFor(() => expect(warn).toHaveBeenCalled());
      expect(device.held()).toEqual([token]);
      expect(getPushRegistrationHealth().removalFailed).toBe(1);
      if (method === "reconnect") {
        fake.setConnected(false);
        fake.setConnected(true);
      } else {
        retryPushRemoval();
      }
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      expect(getPushRegistrationHealth().removalFailed).toBe(0);
      expect(fake.revocations).toEqual([token, token]);
      expect(device.service.resolve).not.toHaveBeenCalled();
      expect(fake.registrations).toEqual([]);
    } finally {
      stop();
      warn.mockRestore();
    }
  });

  it("keeps the old registration proof until foreground permission loss is acknowledged, then restores push after a later grant", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const token = "fcm:synthetic-device";
    const fake = createFakePushClient({
      pushTokenRevocation: true, pilsnerNativePushTokens: true,
      unregister: vi.fn().mockRejectedValueOnce(new Error(token)).mockResolvedValue(undefined),
    });
    const device = deviceService([token]);
    device.service.requiresNativeHost = true;
    device.setTarget({ kind: "granted", token });
    const stop = startSubscription({ ...makeSettingsEnv(), client: fake.client, serverId: "srv-test" }, device.service);
    try {
      await vi.waitFor(() => expect(fake.registrations).toHaveLength(1));
      device.setTarget({ kind: "denied" });
      device.refresh();
      await vi.waitFor(() => expect(getPushRegistrationHealth().removalFailed).toBe(1));
      expect(device.held()).toEqual([token]);
      retryPushRemoval();
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      expect(fake.revocations).toEqual([token, token]);
      expect(fake.registrations).toHaveLength(1);
      device.setTarget({ kind: "granted", token });
      device.refresh();
      await vi.waitFor(() => expect(fake.registrations).toHaveLength(2));
    } finally {
      stop();
      warn.mockRestore();
    }
  });

  it("reports a foreground permission removal in progress until the host acknowledges it", async () => {
    let acknowledge = () => {};
    const pending = new Promise<void>((resolve) => { acknowledge = resolve; });
    const token = "fcm:synthetic-device";
    const fake = createFakePushClient({
      pushTokenRevocation: true, pilsnerNativePushTokens: true, unregister: () => pending,
    });
    const device = deviceService([token]);
    device.service.requiresNativeHost = true;
    device.setTarget({ kind: "denied" });
    const stop = startSubscription({ ...makeSettingsEnv(), client: fake.client, serverId: "srv-test" }, device.service);
    try {
      await vi.waitFor(() => expect(fake.revocations).toEqual([token]));
      expect(getPushRegistrationHealth().checking).toBe(1);
      expect(device.held()).toEqual([token]);
      acknowledge();
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      await vi.waitFor(() => expect(getPushRegistrationHealth().checking).toBe(0));
    } finally {
      acknowledge();
      stop();
    }
  });

  it("does not send an old opt-in when reviews are disabled while reading device state", async () => {
    const fake = createFakePushClient({
      pushNotificationPreferences: true,
      pilsnerWorkflowReviewPush: true,
    });
    const device = deviceService([OLD]);
    const held = nextResolution<string[]>();
    device.service.readHeld = vi.fn(() => held.promise);
    const env = makeSettingsEnv({
      ...DEFAULT_NOTIFICATION_PREFERENCES,
      events: { ...DEFAULT_NOTIFICATION_PREFERENCES.events, workflowReview: true },
    });
    const stop = startSubscription({
      ...env, client: fake.client, serverId: "srv-test",
    }, device.service);
    await vi.waitFor(() => expect(device.service.readHeld).toHaveBeenCalled());
    await saveAppSettings({
      queryClient: env.queryClient, deps: env.settingsDeps,
      updates: { notifications: DEFAULT_NOTIFICATION_PREFERENCES },
    });
    held.resolve([OLD]);
    await vi.waitFor(() => expect(fake.registrations).toHaveLength(1));
    expect(fake.registrations[0]?.preferences).toEqual(DEFAULT_NOTIFICATION_PREFERENCES);
    stop();
  });

  it("omits the opt-in if the grant is revoked while loading held tokens", async () => {
    const fake = createFakePushClient({
      pushNotificationPreferences: true,
      pilsnerWorkflowReviewPush: true,
    });
    const device = deviceService([OLD]);
    const held = nextResolution<string[]>();
    device.service.readHeld = vi.fn(() => held.promise);
    const stop = startSubscription({
      ...makeSettingsEnv({
        ...DEFAULT_NOTIFICATION_PREFERENCES,
        events: { ...DEFAULT_NOTIFICATION_PREFERENCES.events, workflowReview: true },
      }),
      client: fake.client,
      serverId: "srv-test",
    }, device.service);

    await vi.waitFor(() => expect(device.service.readHeld).toHaveBeenCalled());
    fake.emitServerInfo({ pushNotificationPreferences: true });
    held.resolve([OLD]);
    await vi.waitFor(() => expect(fake.registrations).toHaveLength(1));
    expect(fake.registrations[0]?.preferences).toEqual(PINNED_PREFERENCES);
    stop();
  });

  it("only revokes legacy hosted tokens on an older host, then uses the native feature when announced", async () => {
    const fake = createFakePushClient({ pushTokenRevocation: true });
    const device = deviceService([OLD, "fcm:stored"]);
    device.service.requiresNativeHost = true;
    device.setTarget({ kind: "granted", token: "fcm:replacement" });
    const stop = begin(fake, device);

    await vi.waitFor(() => expect(device.held()).toEqual(["fcm:stored"]));
    expect(fake.revocations).toEqual([OLD]);
    expect(device.service.resolve).not.toHaveBeenCalled();
    expect(fake.registrations).toEqual([]);
    fake.emitServerInfo({ pushTokenRevocation: true, pilsnerNativePushTokens: true });
    await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual(["fcm:replacement"]));
    expect(fake.revocations).toEqual([OLD, "fcm:stored"]);
    expect(device.held()).toEqual(["fcm:replacement"]);
    stop();
  });

  it("waits for supported revocation before rotating a stored token", async () => {
    const ack = nextResolution<void>();
    const fake = createFakePushClient({ pushTokenRevocation: true, unregister: () => ack.promise });
    const device = deviceService([OLD]);
    device.setTarget({ kind: "granted", token: NEW });
    const stop = begin(fake, device);

    await vi.waitFor(() => expect(fake.revocations).toEqual([OLD]));
    expect(fake.registrations).toEqual([]);
    expect(device.held()).toEqual([OLD]);
    ack.resolve();
    await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual([NEW]));
    expect(device.held()).toEqual([NEW]);
    stop();
  });

  it("proves the stored legacy token on the connected socket before rotating", async () => {
    const fake = createFakePushClient();
    const device = deviceService([OLD]);
    device.setTarget({ kind: "granted", token: NEW });
    const stop = begin(fake, device);

    await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual([OLD, NEW]));
    expect(fake.revocations).toEqual([]);
    expect(device.held()).toEqual([OLD, NEW]);
    device.refresh({ type: "ios", data: "new-apns-token" });
    await vi.waitFor(() => expect(device.service.resolve).toHaveBeenCalledTimes(2));
    expect(fake.registrations).toHaveLength(2);
    stop();
  });

  it("retains the proof for OS denial while offline and revokes it when reconnected", async () => {
    const fake = createFakePushClient({ isConnected: false, pushTokenRevocation: true });
    const device = deviceService([OLD]);
    device.setTarget({ kind: "denied" });
    const stop = begin(fake, device);

    await vi.waitFor(() => expect(device.service.resolve).toHaveBeenCalledTimes(1));
    expect(fake.revocations).toEqual([]);
    expect(device.held()).toEqual([OLD]);
    fake.setConnected(true);
    await vi.waitFor(() => expect(device.held()).toEqual([]));
    expect(fake.revocations).toEqual([OLD]);
    expect(fake.registrations).toEqual([]);
    stop();
  });

  it("retains proof on revoke failure and retries only when triggered without logging raw errors", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const fake = createFakePushClient({
      pushTokenRevocation: true,
      unregister: vi.fn().mockRejectedValueOnce(new Error(OLD)).mockResolvedValue(undefined),
    });
    const device = deviceService([OLD]);
    device.setTarget({ kind: "denied" });
    const stop = begin(fake, device);

    try {
      await vi.waitFor(() => expect(warn).toHaveBeenCalled());
      expect(warn.mock.calls).toEqual([["[PushNotifications] Could not update push registration"]]);
      expect(fake.revocations).toEqual([OLD]);
      expect(device.held()).toEqual([OLD]);
      device.refresh();
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      expect(fake.revocations).toEqual([OLD, OLD]);
      expect(fake.registrations).toEqual([]);
    } finally {
      stop();
      warn.mockRestore();
    }
  });

  it("coalesces token changes, discards stale results and removes listeners on disposal", async () => {
    const query = nextResolution<TokenResolution>();
    const fake = createFakePushClient();
    const device = deviceService();
    vi.mocked(device.service.resolve).mockReturnValueOnce(query.promise);
    const stop = begin(fake, device);
    expect(device.listeners.size).toBe(1);

    device.refresh({ data: "older-native-event" });
    device.refresh({ data: "latest-native-event" });
    device.setTarget({ kind: "granted", token: LATEST });
    query.resolve({ kind: "granted", token: OLD });
    await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual([LATEST]));
    expect(device.service.resolve).toHaveBeenCalledTimes(2);
    expect(device.service.resolve).toHaveBeenLastCalledWith({
      canPrompt: false, event: { data: "latest-native-event" },
    });

    const pending = nextResolution<TokenResolution>();
    vi.mocked(device.service.resolve).mockReturnValueOnce(pending.promise);
    device.refresh();
    stop();
    expect(device.listeners.size).toBe(0);
    pending.resolve({ kind: "granted", token: NEW });
    await flushMicrotasks();
    expect(fake.registrations).toHaveLength(1);
    expect(device.held()).toEqual([LATEST]);
  });

  it("revokes on foreground permission loss without waiting for an in-flight token lookup", async () => {
    const token = "fcm:synthetic-held";
    const lookup = nextResolution<TokenResolution>();
    const fake = createFakePushClient({ pushTokenRevocation: true, pilsnerNativePushTokens: true });
    const device = deviceService([token]);
    Object.assign(device.service, {
      requiresNativeHost: true,
      isExplicitlyDenied: vi.fn().mockResolvedValue(true),
    });
    vi.mocked(device.service.resolve).mockReturnValueOnce(lookup.promise);
    const stop = begin(fake, device);
    try {
      expect(device.service.resolve).toHaveBeenCalledTimes(1);
      device.refresh();
      await vi.waitFor(() => expect(fake.revocations).toEqual([token]));
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      lookup.resolve({ kind: "granted", token });
      await flushMicrotasks();
      expect(fake.registrations).toEqual([]);
    } finally {
      stop();
    }
  });

  it("restores registration after denial even if the obsolete native lookup never settles", async () => {
    const token = "fcm:restored";
    const oldLookup = nextResolution<TokenResolution>();
    const fake = createFakePushClient({ pushTokenRevocation: true, pilsnerNativePushTokens: true });
    const device = deviceService([token]);
    device.service.isExplicitlyDenied = vi.fn().mockResolvedValue(true);
    vi.mocked(device.service.resolve).mockReturnValueOnce(oldLookup.promise);
    const stop = begin(fake, device);
    try {
      device.refresh();
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      expect(fake.revocations).toEqual([token]);
      device.setTarget({ kind: "granted", token });
      device.refresh({ data: token });
      await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual([token]));
      oldLookup.resolve({ kind: "denied" });
      await flushMicrotasks();
      expect(fake.revocations).toEqual([token]);
    } finally {
      stop();
    }
  });

  it("ignores an older denial when a later passive probe observes a restored grant", async () => {
    const token = "fcm:restored";
    const lookup = nextResolution<TokenResolution>();
    const older = nextResolution<boolean>();
    const latest = nextResolution<boolean>();
    const fake = createFakePushClient({ pushTokenRevocation: true, pilsnerNativePushTokens: true });
    const device = deviceService([token]);
    device.service.isExplicitlyDenied = vi.fn()
      .mockReturnValueOnce(older.promise).mockReturnValueOnce(latest.promise);
    vi.mocked(device.service.resolve).mockReturnValueOnce(lookup.promise);
    const stop = begin(fake, device);
    try {
      device.refresh();
      device.setTarget({ kind: "granted", token });
      device.refresh();
      latest.resolve(false);
      older.resolve(true);
      await flushMicrotasks();
      expect(fake.revocations).toEqual([]);
      lookup.resolve({ kind: "denied" });
      await vi.waitFor(() => expect(fake.registrations.map(({ token }) => token)).toEqual([token]));
    } finally {
      stop();
    }
  });

  it("does not let a delayed foreground probe revoke a newer completed registration", async () => {
    const token = "fcm:restored";
    const lookup = nextResolution<TokenResolution>();
    const probe = nextResolution<boolean>();
    const fake = createFakePushClient({ pushTokenRevocation: true, pilsnerNativePushTokens: true });
    const device = deviceService([token]);
    device.service.isExplicitlyDenied = vi.fn().mockReturnValueOnce(probe.promise);
    vi.mocked(device.service.resolve).mockReturnValueOnce(lookup.promise);
    const stop = begin(fake, device);
    try {
      device.setTarget({ kind: "granted", token });
      device.refresh();
      lookup.resolve({ kind: "unavailable" });
      await vi.waitFor(() => expect(fake.registrations.map((r) => r.token)).toEqual([token]));
      probe.resolve(true);
      await flushMicrotasks();
      expect(fake.revocations).toEqual([]);
      expect(device.held()).toEqual([token]);
    } finally {
      stop();
    }
  });

  it("does not revoke after the subscription is disposed during a passive probe", async () => {
    const lookup = nextResolution<TokenResolution>();
    const probe = nextResolution<boolean>();
    const fake = createFakePushClient({ pushTokenRevocation: true });
    const device = deviceService([OLD]);
    device.service.isExplicitlyDenied = vi.fn().mockReturnValueOnce(probe.promise);
    vi.mocked(device.service.resolve).mockReturnValueOnce(lookup.promise);
    const stop = begin(fake, device);
    device.refresh();
    stop();
    probe.resolve(true);
    lookup.resolve({ kind: "denied" });
    await flushMicrotasks();
    expect(fake.revocations).toEqual([]);
    expect(device.held()).toEqual([OLD]);
  });

  it("preserves the held proof and uses the queued lookup after a passive probe fails", async () => {
    const lookup = nextResolution<TokenResolution>();
    const fake = createFakePushClient({ pushTokenRevocation: true });
    const device = deviceService([OLD]);
    device.service.isExplicitlyDenied = vi.fn().mockRejectedValueOnce(new Error("probe unavailable"));
    vi.mocked(device.service.resolve).mockReturnValueOnce(lookup.promise);
    const stop = begin(fake, device);
    try {
      device.refresh();
      await flushMicrotasks();
      expect(fake.revocations).toEqual([]);
      expect(device.held()).toEqual([OLD]);
      device.setTarget({ kind: "denied" });
      lookup.resolve({ kind: "granted", token: OLD });
      await vi.waitFor(() => expect(fake.revocations).toEqual([OLD]));
      await vi.waitFor(() => expect(device.held()).toEqual([]));
      expect(fake.registrations).toEqual([]);
    } finally {
      stop();
    }
  });

  it("drops the granted rotation after a newer OS denial during revocation", async () => {
    const ack = nextResolution<void>();
    const fake = createFakePushClient({ pushTokenRevocation: true, unregister: () => ack.promise });
    const device = deviceService([OLD]);
    device.setTarget({ kind: "granted", token: NEW });
    const stop = begin(fake, device);

    await vi.waitFor(() => expect(fake.revocations).toEqual([OLD]));
    device.setTarget({ kind: "denied" });
    device.refresh();
    ack.resolve();
    await vi.waitFor(() => expect(device.held()).toEqual([]));
    expect(fake.registrations).toEqual([]);
    stop();
  });
});
