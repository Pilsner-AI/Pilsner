import path from "node:path";
import { existsSync } from "node:fs";
import { app, BrowserWindow, Notification, ipcMain, nativeImage } from "electron";
import { getDesktopSettingsStore } from "../settings/desktop-settings-electron.js";

interface NotificationInput {
  title?: unknown;
  body?: unknown;
  data?: unknown;
}

interface NotificationClickPayload {
  data?: Record<string, unknown>;
}

const activeNotifications = new Set<Notification>();

function toTrimmedString(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function toRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function getNotificationIcon(packagedIcon?: string): Electron.NativeImage | null {
  const candidates = [
    ...(packagedIcon ? [packagedIcon] : []),
    path.resolve(__dirname, "../assets/icon.png"),
    path.resolve(__dirname, "../assets/64x64.png"),
    path.resolve(__dirname, "../assets/128x128.png"),
  ];

  for (const iconPath of candidates) {
    if (!existsSync(iconPath)) {
      continue;
    }
    const icon = nativeImage.createFromPath(iconPath);
    if (!icon.isEmpty()) {
      return icon;
    }
  }

  return null;
}

function focusSenderWindow(sender: Electron.WebContents): BrowserWindow | null {
  const win = !sender.isDestroyed() ? BrowserWindow.fromWebContents(sender) : null;
  if (!win || win.isDestroyed()) {
    return null;
  }
  win.show();
  if (win.isMinimized()) {
    win.restore();
  }
  win.focus();
  return win;
}

/**
 * macOS requires a notification to have been shown at least once before
 * the app appears in System Preferences > Notifications. We fire a
 * silent no-op notification during startup to ensure registration.
 */
export function ensureNotificationCenterRegistration(): void {
  if (process.platform !== "darwin" || !Notification.isSupported()) {
    return;
  }

  const probe = new Notification({ title: app.name, silent: true });
  probe.on("show", () => probe.close());
  setTimeout(() => probe.close(), 2_000);
  probe.show();
}

export function registerNotificationHandlers(options?: {
  trust?: (event: Electron.IpcMainInvokeEvent) => boolean;
  icon?: string;
}): void {
  const trust = (event: Electron.IpcMainInvokeEvent) => options?.trust?.(event) ?? true;
  ipcMain.handle("paseo:notification:isSupported", (event) => {
    return trust(event) && Notification.isSupported();
  });

  ipcMain.handle("paseo:notification:send", async (event, rawInput?: NotificationInput | string) => {
    if (!trust(event) || !Notification.isSupported() || activeNotifications.size >= 32) {
      return false;
    }

    const title = toTrimmedString(typeof rawInput === "string" ? rawInput : rawInput?.title);
    if (!title) {
      return false;
    }

    const body = toTrimmedString(typeof rawInput === "string" ? null : rawInput?.body) ?? undefined;
    const data = toRecord(typeof rawInput === "string" ? null : rawInput?.data);
    if (title.length > 200 || (body?.length ?? 0) > 4000) return false;
    if (data) {
      try {
        if (Buffer.byteLength(JSON.stringify(data)) > 8192) return false;
      } catch {
        return false;
      }
    }
    const icon = getNotificationIcon(options?.icon);
    const settings = await getDesktopSettingsStore().get();
    if (!trust(event) || activeNotifications.size >= 32) return false;
    const notification = new Notification({
      title,
      ...(body ? { body } : {}),
      ...(icon ? { icon } : {}),
      silent: !settings.notifications.playSound,
    });

    activeNotifications.add(notification);

    notification.on("click", () => {
      const win = trust(event) ? focusSenderWindow(event.sender) : null;
      if (win && data && Object.keys(data).length > 0) {
        const payload: NotificationClickPayload = { data };
        win.webContents.send("paseo:event:notification-click", payload);
      }
    });

    return new Promise<boolean>((resolve) => {
      const settle = (ok: boolean) => { clearTimeout(timer); resolve(ok); };
      const cleanup = () => {
        activeNotifications.delete(notification);
        event.sender.removeListener("destroyed", onSenderDestroyed);
      };
      const onSenderDestroyed = () => {
        cleanup();
        notification.close();
        settle(false);
      };
      const timer = setTimeout(onSenderDestroyed, 5000);
      timer.unref();
      notification.once("show", () => settle(true));
      notification.once("click", cleanup);
      notification.once("close", () => { cleanup(); settle(false); });
      notification.once("failed", () => { cleanup(); settle(false); });
      event.sender.once("destroyed", onSenderDestroyed);
      notification.show();
    });
  });
}
