/** @vitest-environment jsdom */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { PairedHostJoin } from "./paired-host-join";

const device = vi.hoisted(() => ({
  getPermission: vi.fn<() => Promise<{ granted: boolean; canAskAgain: boolean }>>(),
  requestPermission: vi.fn<() => Promise<{ granted: boolean }>>(),
  onBarcodeScanned: undefined as undefined | ((result: { data: unknown }) => void),
  onMountError: undefined as undefined | (() => void),
  appState: "active",
  listeners: new Set<(status: string) => void>(),
  native: true,
  fdroid: false,
}));

vi.mock("@/constants/platform", () => ({
  get isNative() { return device.native; },
  get isWeb() { return !device.native; },
}));
vi.mock("@/constants/build-profile", () => ({
  get isFdroidBuild() { return device.fdroid; },
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("react-native", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-native")>()),
  AppState: {
    get currentState() { return device.appState; },
    addEventListener(_: string, listener: (status: string) => void) {
      device.listeners.add(listener);
      return { remove: () => device.listeners.delete(listener) };
    },
  },
}));
vi.mock("expo-camera", () => ({
  useCameraPermissions: () => [null, device.requestPermission, device.getPermission],
  CameraView: (props: {
    onBarcodeScanned: typeof device.onBarcodeScanned;
    onMountError: typeof device.onMountError;
    barcodeScannerSettings: { barcodeTypes: string[] };
  }) => {
    device.onBarcodeScanned = props.onBarcodeScanned;
    device.onMountError = props.onMountError;
    return <div data-testid="fake-camera">{props.barcodeScannerSettings.barcodeTypes.join(",")}</div>;
  },
}));
vi.mock("@/components/settings", () => ({
  SettingsCard: "section",
  SettingsRow: "div",
}));
vi.mock("@/components/ui/button", () => ({
  Button: ({
    children, onPress, disabled,
  }: ComponentProps<"button"> & { onPress: () => void }) => (
    <button type="button" disabled={disabled} onClick={onPress}>{children}</button>
  ),
}));
vi.mock("@/components/ui/form-field", () => ({
  Field: ({ children }: ComponentProps<"div">) => <div>{children}</div>,
  FormTextInput: ({
    onChangeText, ...props
  }: Pick<ComponentProps<"input">, "aria-label"> & {
    accessibilityLabel: string;
    onChangeText: (value: string) => void;
  }) => (
    <input aria-label={props.accessibilityLabel} onChange={(e) => onChangeText(e.target.value)} />
  ),
}));

const key = "devices.hosts.join";
const invitation = "pilsner-invite-v1.Zml4dHVyZQ";

function open() {
  let isConnected = true;
  const listeners = new Set<(state: { status: string }) => void>();
  const methods = {
    get isConnected() { return isConnected; },
    subscribeConnectionStatus(listener: (state: { status: string }) => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    reviewPairedHostInvitation: vi.fn(async () => ({
      reviewId: "review_1",
      serverId: "srv_1",
      relayOrigin: "wss://relay.example",
      expiresAt: Date.now() + 60_000,
    })),
    addReviewedHost: vi.fn(),
    dismissPairedHostReview: vi.fn(async () => {}),
  };
  const view = render(<PairedHostJoin client={methods as unknown as DaemonClient} reconcile={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", { name: `${key}.open` }));
  return {
    ...view,
    methods,
    disconnect() {
      isConnected = false;
      listeners.forEach((listener) => listener({ status: "disconnected" }));
    },
  };
}

function scanButton() {
  return screen.getByRole("button", { name: `${key}.scan` });
}

async function startCamera() {
  fireEvent.click(scanButton());
  expect((await screen.findByTestId("fake-camera")).textContent).toBe("qr");
  return device.onBarcodeScanned!;
}

beforeEach(() => {
  device.native = true;
  device.fdroid = false;
  device.appState = "active";
  device.onBarcodeScanned = undefined;
  device.onMountError = undefined;
  device.getPermission.mockReset().mockResolvedValue({ granted: false, canAskAgain: true });
  device.requestPermission.mockReset().mockResolvedValue({ granted: true });
});

afterEach(cleanup);

test("a scan begins on press and reviews a valid invitation once without confirming it", async () => {
  const { methods } = open();
  expect(device.requestPermission).not.toHaveBeenCalled();
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  const scan = await startCamera();
  act(() => {
    scan({ data: "https://example.test/pilsner-invite-v1.Zml4dHVyZQ" });
    scan({ data: `${invitation}\n` });
  });
  expect(screen.getByText(`${key}.scanInvalid`)).toBeTruthy();
  expect(methods.reviewPairedHostInvitation).not.toHaveBeenCalled();
  act(() => {
    scan({ data: invitation });
    scan({ data: invitation });
  });
  await screen.findByText(`${key}.previewTitle`);
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  expect(screen.queryByText(invitation)).toBeNull();
  expect(methods.reviewPairedHostInvitation).toHaveBeenCalledExactlyOnceWith(invitation, expect.any(AbortSignal));
  expect(methods.addReviewedHost).not.toHaveBeenCalled();
});

test("opening an already allowed camera skips the Android permission activity", async () => {
  device.getPermission.mockResolvedValue({ granted: true, canAskAgain: true });
  open();
  await startCamera();
  expect(device.requestPermission).not.toHaveBeenCalled();
});

test("camera denial and a mount error leave paste available", async () => {
  const { methods } = open();
  device.requestPermission.mockResolvedValueOnce({ granted: false });
  fireEvent.click(scanButton());
  await screen.findByText(`${key}.scanUnavailable`);
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  await startCamera();
  act(() => device.onMountError?.());
  expect(screen.getByText(`${key}.scanUnavailable`)).toBeTruthy();
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  fireEvent.change(screen.getByRole("textbox", { name: `${key}.invitation` }), { target: { value: invitation } });
  fireEvent.click(screen.getByRole("button", { name: `${key}.preview` }));
  await screen.findByText(`${key}.previewTitle`);
  expect(methods.reviewPairedHostInvitation).toHaveBeenCalledTimes(1);
});

test("cancel, background, disconnect and unmount stop the scanner and ignore late events", async () => {
  const view = open();
  const first = await startCamera();
  fireEvent.click(screen.getByRole("button", { name: "common.actions.back" }));
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  const second = await startCamera();
  act(() => first({ data: invitation }));
  expect(view.methods.reviewPairedHostInvitation).not.toHaveBeenCalled();
  act(() => {
    device.appState = "background";
    device.listeners.forEach((listener) => listener("background"));
    second({ data: invitation });
  });
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  device.appState = "active";
  const third = await startCamera();
  act(() => {
    view.disconnect();
    third({ data: invitation });
  });
  expect(screen.queryByTestId("fake-camera")).toBeNull();
  expect(view.methods.reviewPairedHostInvitation).not.toHaveBeenCalled();
  view.unmount();
  expect(device.listeners.size).toBe(0);
});

test("a permission response arriving after unmount cannot open the camera", async () => {
  let grant!: (response: { granted: boolean }) => void;
  device.requestPermission.mockImplementationOnce(() => new Promise((resolve) => { grant = resolve; }));
  const { unmount } = open();
  fireEvent.click(scanButton());
  await waitFor(() => expect(device.requestPermission).toHaveBeenCalledOnce());
  unmount();
  await act(async () => grant({ granted: true }));
  expect(device.onBarcodeScanned).toBeUndefined();
});

test.each(["web", "fdroid"])("%s keeps the invitation paste path without camera", (platform) => {
  device.native = platform !== "web";
  device.fdroid = platform === "fdroid";
  open();
  expect(screen.queryByRole("button", { name: `${key}.scan` })).toBeNull();
  expect(screen.getByRole("textbox", { name: `${key}.invitation` })).toBeTruthy();
  expect(device.requestPermission).not.toHaveBeenCalled();
});
