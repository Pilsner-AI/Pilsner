import { EventEmitter } from "node:events";
import { app, type BrowserWindow, powerMonitor } from "electron";
import { describe, expect, it, vi } from "vitest";

import { setupDarwinCompositorWatchdog, shouldRecoverFromFrameStall } from ".";

vi.mock("electron", async () => {
  const { EventEmitter } = await import("node:events");
  return { app: { getAppMetrics: vi.fn(() => []) }, powerMonitor: new EventEmitter() };
});

describe("compositor-watchdog", () => {
  it.skipIf(process.platform === "darwin")("does not probe or install timers off macOS", () => {
    const installTimer = vi.spyOn(globalThis, "setInterval");
    const once = vi.fn();
    const executeJavaScript = vi.fn();
    try {
      setupDarwinCompositorWatchdog({ once, webContents: { executeJavaScript } } as unknown as BrowserWindow);
      expect(installTimer).not.toHaveBeenCalled();
      expect(once).not.toHaveBeenCalled();
      expect(executeJavaScript).not.toHaveBeenCalled();
    } finally {
      installTimer.mockRestore();
    }
  });

  it("coalesces pending probes and ignores a result queued before the window hid", async () => {
    const originalPlatform = process.platform;
    Object.defineProperty(process, "platform", { value: "darwin" });
    vi.useFakeTimers();
    const metrics = vi.mocked(app.getAppMetrics);
    metrics.mockClear();
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    const result = { visibilityState: "visible", producedFrame: false };
    let complete!: (value: typeof result) => void;
    const executeJavaScript = vi.fn(async () => result)
      .mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    const fixture = Object.assign(new EventEmitter(), {
      isDestroyed: () => false,
      isVisible: () => true,
      isMinimized: () => false,
      webContents: { executeJavaScript },
    });
    try {
      setupDarwinCompositorWatchdog(fixture as unknown as BrowserWindow);
      await vi.advanceTimersByTimeAsync(6_000);
      expect(executeJavaScript).toHaveBeenCalledTimes(1);
      fixture.emit("hide");
      complete(result);
      await vi.advanceTimersByTimeAsync(4_000);
      expect(executeJavaScript).toHaveBeenCalledTimes(3);
      expect(metrics).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(2_000);
      expect(metrics).toHaveBeenCalledTimes(1);
    } finally {
      fixture.emit("closed");
      vi.useRealTimers();
      warning.mockRestore();
      Object.defineProperty(process, "platform", { value: originalPlatform });
    }
    expect(powerMonitor.listenerCount("lock-screen")).toBe(0);
    expect(powerMonitor.listenerCount("unlock-screen")).toBe(0);
  });

  describe("shouldRecoverFromFrameStall", () => {
    const recoverable = {
      stalledChecks: 3,
      recovering: false,
      msSinceLastRecovery: 120_000,
      consecutiveRecoveries: 0,
    };

    it("recovers once the stall threshold is reached", () => {
      expect(shouldRecoverFromFrameStall(recoverable)).toBe(true);
    });

    it("waits until the stall threshold is reached", () => {
      expect(shouldRecoverFromFrameStall({ ...recoverable, stalledChecks: 2 })).toBe(false);
    });

    it("does not recover while a recovery is already in progress", () => {
      expect(shouldRecoverFromFrameStall({ ...recoverable, recovering: true })).toBe(false);
    });

    it("respects the cooldown between recoveries", () => {
      expect(shouldRecoverFromFrameStall({ ...recoverable, msSinceLastRecovery: 30_000 })).toBe(
        false,
      );
    });

    it("stops recovering after the consecutive-recovery cap", () => {
      expect(shouldRecoverFromFrameStall({ ...recoverable, consecutiveRecoveries: 3 })).toBe(false);
    });
  });
});
