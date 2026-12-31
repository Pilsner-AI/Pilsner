/** @vitest-environment jsdom */
import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useImageAttachmentPicker } from "./use-image-attachment-picker";

const state = vi.hoisted(() => ({
  os: "ios",
  fdroid: false,
  alert: vi.fn(),
  getCamera: vi.fn(),
  requestCamera: vi.fn(),
  camera: vi.fn(),
  library: vi.fn(),
  pending: vi.fn(),
  normalize: vi.fn(),
}));

vi.mock("react-native", () => ({
  Alert: { alert: state.alert },
  Platform: { get OS() { return state.os; } },
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("@/constants/platform", () => ({ isWeb: false }));
vi.mock("@/constants/build-profile", () => ({ get isFdroidBuild() { return state.fdroid; } }));
vi.mock("@/desktop/host", () => ({ getDesktopHost: vi.fn(), isElectronRuntime: () => false }));
vi.mock("@/hooks/image-attachment-picker", () => ({
  normalizePickedImageAssets: state.normalize,
  pickImagesWithDesktopDialog: vi.fn(),
}));
vi.mock("expo-image-picker", () => ({
  PermissionStatus: { UNDETERMINED: "undetermined" },
  useMediaLibraryPermissions: () => [{ granted: true }, vi.fn()],
  getCameraPermissionsAsync: state.getCamera,
  requestCameraPermissionsAsync: state.requestCamera,
  launchCameraAsync: state.camera,
  launchImageLibraryAsync: state.library,
  getPendingResultAsync: state.pending,
}));

const asset = { uri: "file:///synthetic.jpg", mimeType: "image/jpeg" };

describe("composer camera picker", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    state.os = "ios";
    state.fdroid = false;
    state.getCamera.mockResolvedValue({ granted: true, canAskAgain: true });
  });
  afterEach(cleanup);

  it.each(["web", "macos", "windows"])("does not expose the camera on %s", (os) => {
    state.os = os;
    expect(renderHook(useImageAttachmentPicker).result.current.takePhoto).toBeNull();
    expect(state.getCamera).not.toHaveBeenCalled();
  });

  it("does not expose the camera in the F-Droid build", () => {
    state.os = "android";
    state.fdroid = true;
    expect(renderHook(useImageAttachmentPicker).result.current.takePhoto).toBeNull();
  });

  it("requests camera access, reports denial, and can retry after access is granted", async () => {
    state.getCamera.mockResolvedValueOnce({ granted: false, canAskAgain: true });
    state.requestCamera.mockResolvedValue({ granted: false, canAskAgain: false });
    state.camera.mockResolvedValue({ canceled: false, assets: [asset] });
    state.normalize.mockResolvedValue(["synthetic normalized asset"]);
    const { result } = renderHook(useImageAttachmentPicker);

    await expect(result.current.takePhoto?.()).resolves.toBeNull();
    expect(state.requestCamera).toHaveBeenCalledTimes(1);
    expect(state.alert).toHaveBeenCalledWith(
      "imageAttachmentPicker.permissionTitle",
      "imageAttachmentPicker.cameraPermissionMessage",
    );
    expect(state.camera).not.toHaveBeenCalled();
    await expect(result.current.takePhoto?.()).resolves.toEqual(["synthetic normalized asset"]);
    expect(state.camera).toHaveBeenCalledWith(expect.objectContaining({
      mediaTypes: ["images"],
      allowsMultipleSelection: false,
    }));
    expect(state.normalize).toHaveBeenCalledWith([asset]);
  });

  it("does not request a permanently denied permission", async () => {
    state.getCamera.mockResolvedValue({ granted: false, canAskAgain: false });
    const { result } = renderHook(useImageAttachmentPicker);
    await expect(result.current.takePhoto?.()).resolves.toBeNull();
    expect(state.requestCamera).not.toHaveBeenCalled();
    expect(state.camera).not.toHaveBeenCalled();
  });

  it("handles cancel silently, reports camera failure, and leaves the picker available", async () => {
    state.camera
      .mockResolvedValueOnce({ canceled: true, assets: null })
      .mockRejectedValueOnce(new Error("synthetic camera failure"))
      .mockResolvedValueOnce({ canceled: false, assets: [asset] });
    state.normalize.mockResolvedValue(["synthetic normalized asset"]);
    const { result } = renderHook(useImageAttachmentPicker);
    await expect(result.current.takePhoto?.()).resolves.toBeNull();
    expect(state.alert).not.toHaveBeenCalled();
    expect(state.normalize).not.toHaveBeenCalled();
    await expect(result.current.takePhoto?.()).resolves.toBeNull();
    expect(state.alert).toHaveBeenCalledWith(
      "imageAttachmentPicker.errorTitle",
      "imageAttachmentPicker.failedToTakePhoto",
    );
    await expect(result.current.takePhoto?.()).resolves.toEqual(["synthetic normalized asset"]);
  });

  it("does not route Android results recovered without a draft into an image-library selection", async () => {
    state.os = "android";
    state.pending.mockResolvedValue({ canceled: false, assets: [asset] });
    state.library.mockResolvedValue({ canceled: true, assets: null });
    const { result } = renderHook(useImageAttachmentPicker);
    await expect(result.current.pickImages()).resolves.toBeNull();
    expect(state.pending).not.toHaveBeenCalled();
    expect(state.normalize).not.toHaveBeenCalled();
  });
});
