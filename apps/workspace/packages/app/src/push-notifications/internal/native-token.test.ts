import { beforeEach, describe, expect, it, vi } from "vitest";

const mock = vi.hoisted(() => ({
  build: { fdroidBuild: false },
  platform: { OS: "android" },
  state: "active",
  setupChannel: vi.fn(),
  permissions: vi.fn(),
  ask: vi.fn(),
  nativeToken: vi.fn(),
  configuration: vi.fn(),
  addPushTokenListener: vi.fn(),
  addAppStateListener: vi.fn(),
  getItem: vi.fn(),
  setItem: vi.fn(),
  removeItem: vi.fn(),
}));

vi.mock("@react-native-async-storage/async-storage", () => ({
  default: { getItem: mock.getItem, setItem: mock.setItem, removeItem: mock.removeItem },
}));
vi.mock("expo-constants", () => ({ default: { expoConfig: { extra: mock.build } } }));
vi.mock("expo-modules-core", () => ({
  requireOptionalNativeModule: () => mock.configuration(),
}));
vi.mock("expo-notifications", () => ({
  AndroidImportance: { DEFAULT: 3 },
  PermissionStatus: { GRANTED: "granted", UNDETERMINED: "undetermined", DENIED: "denied" },
  setNotificationChannelAsync: mock.setupChannel,
  getPermissionsAsync: mock.permissions,
  requestPermissionsAsync: mock.ask,
  getDevicePushTokenAsync: mock.nativeToken,
  addPushTokenListener: mock.addPushTokenListener,
}));
vi.mock("react-native", () => ({
  Platform: mock.platform,
  AppState: { get currentState() { return mock.state; }, addEventListener: mock.addAppStateListener },
}));

import { nativePushTokenService as service, readPushPermission, requestPushPermission } from "./native-token";

beforeEach(() => {
  vi.clearAllMocks();
  mock.build.fdroidBuild = false;
  mock.platform.OS = "android";
  mock.configuration.mockReturnValue(null);
  mock.state = "active";
  mock.getItem.mockResolvedValue(null);
  mock.setItem.mockResolvedValue(undefined);
  mock.permissions.mockResolvedValue({ status: "granted", canAskAgain: true });
  mock.ask.mockResolvedValue({ status: "granted", canAskAgain: true });
  mock.nativeToken.mockResolvedValue({ type: "android", data: "test-fcm-device" });
});

describe("Native push registration adapter", () => {
  it("reports missing Android Firebase resources before requesting permission or a token", async () => {
    mock.configuration.mockReturnValue({ hasFirebaseConfiguration: () => false });
    expect(await readPushPermission()).toBe("unconfigured");
    expect(await requestPushPermission()).toBe("unconfigured");
    expect(await service.resolve({ canPrompt: true })).toEqual({ kind: "denied" });
    expect(mock.setupChannel).not.toHaveBeenCalled();
    expect(mock.permissions).not.toHaveBeenCalled();
    expect(mock.ask).not.toHaveBeenCalled();
    expect(mock.nativeToken).not.toHaveBeenCalled();
    mock.build.fdroidBuild = true;
    expect(await readPushPermission()).toBe("unsupported");
  });

  it("reads an Android denial without prompting, setting a channel, or getting a token", async () => {
    mock.permissions.mockResolvedValue({ status: "denied", canAskAgain: true });
    expect(await service.isExplicitlyDenied?.()).toBe(true);
    mock.permissions.mockResolvedValue({ status: "granted", canAskAgain: true });
    expect(await service.isExplicitlyDenied?.()).toBe(false);
    expect(mock.setupChannel).not.toHaveBeenCalled();
    expect(mock.ask).not.toHaveBeenCalled();
    expect(mock.nativeToken).not.toHaveBeenCalled();
  });

  it("discards a passive denial sampled before an explicit prompt starts", async () => {
    let finishRead!: (permission: { status: string; canAskAgain: boolean }) => void;
    let finishPrompt!: (permission: { status: string; canAskAgain: boolean }) => void;
    mock.permissions
      .mockImplementationOnce(() => new Promise((resolve) => { finishRead = resolve; }))
      .mockResolvedValueOnce({ status: "undetermined", canAskAgain: true })
      .mockResolvedValueOnce({ status: "undetermined", canAskAgain: true });
    mock.ask.mockImplementationOnce(() => new Promise((resolve) => { finishPrompt = resolve; }));

    const probe = service.isExplicitlyDenied?.();
    const prompt = requestPushPermission();
    await vi.waitFor(() => expect(mock.ask).toHaveBeenCalledTimes(1));
    expect(await service.isExplicitlyDenied?.()).toBe(false);
    finishPrompt({ status: "granted", canAskAgain: true });
    await expect(prompt).resolves.toBe("allowed");
    finishRead({ status: "denied", canAskAgain: true });
    await expect(probe).resolves.toBe(false);
    expect(mock.nativeToken).not.toHaveBeenCalled();
  });

  it("continues normal eligibility on iOS and when Android resources are present", async () => {
    mock.configuration.mockReturnValue({ hasFirebaseConfiguration: () => true });
    expect(await service.resolve({ canPrompt: false })).toEqual({
      kind: "granted", token: "fcm:test-fcm-device",
    });
    mock.configuration.mockClear();
    mock.platform.OS = "ios";
    expect(await readPushPermission()).toBe("allowed");
    expect(mock.configuration).not.toHaveBeenCalled();
  });

  it("waits for the Android channel before permission checks or the initial permission prompt", async () => {
    let finishChannel!: () => void;
    mock.setupChannel.mockReturnValueOnce(new Promise<void>((resolve) => { finishChannel = resolve; }));
    mock.permissions.mockResolvedValue({ status: "undetermined", canAskAgain: true });
    const result = service.resolve({ canPrompt: true });

    expect(mock.setupChannel).toHaveBeenCalledWith("default", { name: "default", importance: 3 });
    expect(mock.permissions).not.toHaveBeenCalled();
    expect(mock.ask).not.toHaveBeenCalled();
    finishChannel();
    expect(await result).toEqual({ kind: "granted", token: "fcm:test-fcm-device" });
    expect(mock.ask).toHaveBeenCalledOnce();
  });

  it("does not prompt or fetch a token after denial, on a passive check, or in the F-Droid build", async () => {
    mock.permissions.mockResolvedValue({ status: "denied", canAskAgain: false });
    expect(await service.resolve({ canPrompt: true })).toEqual({ kind: "denied" });
    mock.permissions.mockResolvedValue({ status: "undetermined", canAskAgain: true });
    expect(await service.resolve({ canPrompt: false })).toEqual({ kind: "denied" });
    mock.build.fdroidBuild = true;
    expect(await service.resolve({ canPrompt: true })).toEqual({ kind: "denied" });
    expect(mock.ask).not.toHaveBeenCalled();
    expect(mock.nativeToken).not.toHaveBeenCalled();
  });

  it("checks permission without prompting or obtaining a token and explicitly requests only when eligible", async () => {
    mock.permissions.mockResolvedValue({ status: "undetermined", canAskAgain: true });
    expect(await readPushPermission()).toBe("ask");
    expect(mock.ask).not.toHaveBeenCalled();
    expect(mock.nativeToken).not.toHaveBeenCalled();
    mock.ask.mockImplementationOnce(async () => {
      const granted = { status: "granted", canAskAgain: true };
      mock.permissions.mockResolvedValue(granted);
      return granted;
    });
    expect(await requestPushPermission()).toBe("allowed");
    expect(mock.ask).toHaveBeenCalledOnce();
    expect(mock.nativeToken).not.toHaveBeenCalled();
    mock.permissions.mockResolvedValue({ status: "denied", canAskAgain: false });
    expect(await requestPushPermission()).toBe("blocked");
    expect(mock.ask).toHaveBeenCalledOnce();
  });

  it("recognizes an askable Android first install without automatically prompting", async () => {
    mock.permissions.mockResolvedValue({ status: "denied", canAskAgain: true });
    expect(await readPushPermission()).toBe("ask");
    expect(await service.resolve({ canPrompt: false })).toEqual({ kind: "denied" });
    expect(mock.ask).not.toHaveBeenCalled();
    mock.getItem.mockResolvedValue("1");
    expect(await readPushPermission()).toBe("blocked");
    expect(mock.ask).not.toHaveBeenCalled();
  });

  it("uses the token from the native callback without fetching it again and refreshes only on foreground transitions", async () => {
    const removeToken = vi.fn();
    const removeAppState = vi.fn();
    mock.addPushTokenListener.mockReturnValue({ remove: removeToken });
    mock.addAppStateListener.mockReturnValue({ remove: removeAppState });
    const refresh = vi.fn();
    const dispose = service.subscribe(refresh);
    const appState = mock.addAppStateListener.mock.calls[0][1];
    const native = mock.addPushTokenListener.mock.calls[0][0];
    const event = { type: "android", data: "fixture-fcm-device" };
    appState("active");
    appState("background");
    appState("active");
    appState("active");
    native(event);

    expect(refresh.mock.calls).toEqual([[], [event]]);
    expect(await service.resolve({ canPrompt: false, event })).toEqual({
      kind: "granted", token: "fcm:fixture-fcm-device",
    });
    expect(mock.nativeToken).not.toHaveBeenCalled();
    dispose();
    expect(removeToken).toHaveBeenCalledOnce();
    expect(removeAppState).toHaveBeenCalledOnce();
  });

  it("rechecks a permission changed in Settings when returning to the foreground", async () => {
    mock.addPushTokenListener.mockReturnValue({ remove: vi.fn() });
    mock.addAppStateListener.mockReturnValue({ remove: vi.fn() });
    const results: Array<ReturnType<typeof service.resolve>> = [];
    const dispose = service.subscribe(() => results.push(service.resolve({ canPrompt: false })));
    const onAppState = mock.addAppStateListener.mock.calls[0][1];
    try {
      onAppState("background");
      mock.permissions.mockResolvedValue({ status: "denied", canAskAgain: false });
      expect(results).toHaveLength(0);
      onAppState("active");
      expect(await results[0]).toEqual({ kind: "denied" });
      expect(mock.nativeToken).not.toHaveBeenCalled();
      onAppState("background");
      mock.permissions.mockResolvedValue({ status: "granted", canAskAgain: true });
      mock.nativeToken.mockResolvedValue({ type: "android", data: "fixture-restored" });
      onAppState("active");
      expect(await results[1]).toEqual({ kind: "granted", token: "fcm:fixture-restored" });
      expect(mock.ask).not.toHaveBeenCalled();
    } finally {
      dispose();
    }
  });

  it("normalizes APNs data and refuses tokens from the wrong platform", async () => {
    mock.platform.OS = "ios";
    const ios = "AB".repeat(32);
    mock.nativeToken.mockResolvedValueOnce({ type: "ios", data: ios });
    expect(await service.resolve({ canPrompt: false })).toEqual({
      kind: "granted", token: "apns:" + ios.toLowerCase(),
    });
    expect(await service.resolve({ canPrompt: false, event: { type: "android", data: "wrong" } }))
      .toEqual({ kind: "unavailable" });
  });

  it("reads old single-token caches and persists all bounded proofs through a rotation", async () => {
    mock.getItem.mockResolvedValueOnce("ExponentPushToken[old]");
    expect(await service.readHeld("fixture")).toEqual(["ExponentPushToken[old]"]);
    await service.writeHeld("fixture", ["ExpoPushToken[old]", "fcm:new"]);
    expect(mock.setItem).toHaveBeenCalledWith(
      "@pilsner:expo-push-token:fixture",
      '["ExpoPushToken[old]","fcm:new"]',
    );
    await service.writeHeld("fixture", []);
    expect(mock.removeItem).toHaveBeenCalledWith("@pilsner:expo-push-token:fixture");
  });
});
