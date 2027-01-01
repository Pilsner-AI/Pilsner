/** @vitest-environment jsdom */
import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useFilePicker } from "./use-file-picker";

const native = vi.hoisted(() => ({ pick: vi.fn(), read: vi.fn() }));
vi.mock("expo-document-picker", () => ({ getDocumentAsync: native.pick }));
vi.mock("expo-file-system", () => ({ File: class { bytes = native.read; } }));
vi.mock("@/constants/platform", () => ({ isWeb: false }));
vi.mock("@/desktop/host", () => ({ getDesktopHost: vi.fn(), isElectronRuntime: () => false }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

it("requests only host-supported types and normalizes generic metadata without reading", async () => {
  native.pick.mockResolvedValue({ canceled: false, assets: [
    { uri: "file:///notes.md", name: "notes.md", mimeType: "application/octet-stream" },
  ] });
  const { result } = renderHook(() => useFilePicker());
  const selected = await result.current.pickFiles();
  expect(selected?.[0]).toMatchObject({ fileName: "notes.md", mimeType: "text/markdown" });
  expect(native.pick).toHaveBeenCalledWith(expect.objectContaining({ type: [
    "image/png", "image/jpeg", "image/gif", "image/webp", "application/json", "text/markdown", "text/plain",
  ] }));
  expect(native.read).not.toHaveBeenCalled();
});

it("refuses an untyped movie if the system picker returns it despite the MIME filter", async () => {
  native.pick.mockResolvedValue({ canceled: false, assets: [
    { uri: "file:///clip.mov", name: "clip.mov" },
  ] });
  const error = vi.spyOn(console, "error").mockImplementation(() => {});
  try {
    const { result } = renderHook(() => useFilePicker());
    await expect(result.current.pickFiles()).rejects.toThrow("Choose a PNG");
    expect(native.read).not.toHaveBeenCalled();
  } finally {
    error.mockRestore();
  }
});
