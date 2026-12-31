import { beforeEach, expect, it, vi } from "vitest";
import { supportsNativeDiffCanvas } from "./native-canvas-capability";

const state = vi.hoisted(() => ({
  platform: { OS: "ios" },
  optionalModule: vi.fn(),
}));

vi.mock("react-native", () => ({ Platform: state.platform }));
vi.mock("expo-modules-core", () => ({ requireOptionalNativeModule: state.optionalModule }));

beforeEach(() => {
  state.platform.OS = "ios";
  state.optionalModule.mockReset();
});

it("only enables the iOS diff canvas when the native shell confirms a Metal device", () => {
  state.optionalModule.mockReturnValueOnce(null)
    .mockReturnValueOnce({})
    .mockReturnValueOnce({ hasMetalDevice: () => false })
    .mockReturnValueOnce({ hasMetalDevice: () => true });
  expect(supportsNativeDiffCanvas()).toBe(false);
  expect(supportsNativeDiffCanvas()).toBe(false);
  expect(supportsNativeDiffCanvas()).toBe(false);
  expect(supportsNativeDiffCanvas()).toBe(true);
  expect(state.optionalModule).toHaveBeenCalledWith("PaseoWindowLayout");
});

it("keeps the Android canvas without asking for the Apple capability", () => {
  state.platform.OS = "android";
  expect(supportsNativeDiffCanvas()).toBe(true);
  expect(state.optionalModule).not.toHaveBeenCalled();
});
