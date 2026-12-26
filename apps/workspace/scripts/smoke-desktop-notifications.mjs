import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { on, once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const [executable] = process.argv.slice(2);
assert.ok(executable && process.env.DBUS_SESSION_BUS_ADDRESS, "Use an unpacked Desktop and a private D-Bus session");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-notifications-"));
const env = {
  ...process.env, PILSNER_HOME: join(root, "host"), PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const bus = spawn("/usr/bin/python3", ["-B", fileURLToPath(new URL("./desktop-notification-fixture.py", import.meta.url))],
  { env, stdio: ["ignore", "pipe", "inherit"] });
const lines = createInterface({ input: bus.stdout });
const messages = on(lines, "line", { close: ["close"] });
const nextMessage = async () => {
  const result = await messages.next();
  assert.ok(!result.done, "The notification service unexpectedly stopped");
  return JSON.parse(result.value[0]);
};
let application;
try {
  assert.deepEqual(await nextMessage(), { ready: true });
  application = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const first = await application.firstWindow();
  const secondPending = application.waitForEvent("window");
  await application.evaluate(({ Menu }) => Menu.getApplicationMenu().items.find(item => item.label === "File")
    .submenu.items[0].click());
  const second = await secondPending;
  for (const page of [first, second]) {
    await page.waitForFunction(() => Boolean(window.paseoDesktop?.notification));
    await page.evaluate(() => {
      window.notificationClicks = [];
      window.paseoDesktop.events.on("notification-click", event => window.notificationClicks.push(event));
    });
  }
  assert.equal(await first.evaluate(() => window.paseoDesktop.notification.isSupported()), true);
  const patched = await first.evaluate(() => window.paseoDesktop.invoke("patch_desktop_settings", {
    notifications: { playSound: false },
  }));
  assert.equal(patched.notifications.playSound, false);
  const stored = await second.evaluate(() => window.paseoDesktop.invoke("get_desktop_settings"));
  assert.equal(stored.notifications.playSound, false);
  const payload = { title: "Pilsner notification fixture", body: "Delivered on a private bus", data: { fixture: "first window" } };
  assert.equal(await first.evaluate(input => window.paseoDesktop.notification.sendNotification(input), payload), true);
  const posted = await nextMessage();
  assert.equal(posted.title, payload.title);
  assert.equal(posted.body, payload.body);
  assert.ok(posted.hints.includes("image-data"));
  assert.ok(posted.actions.includes("default"));
  execFileSync("gdbus", ["call", "--session", "--dest", "org.freedesktop.Notifications", "--object-path",
    "/org/freedesktop/Notifications", "--method", "app.pilsner.Fixture.Click", String(posted.id)], { env });
  await first.waitForFunction(() => window.notificationClicks.length === 1);
  assert.deepEqual(await first.evaluate(() => window.notificationClicks), [{ data: payload.data }]);
  assert.deepEqual(await second.evaluate(() => window.notificationClicks), []);
  console.log("PASS: Native delivery preserves title, body, and icon; click returns to its own window and the sound preference persists.");

  const unsupported = await application.evaluate(async ({ app, BrowserWindow }) => {
    const other = new BrowserWindow({
      show: false,
      webPreferences: {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        preload: app.getAppPath() + "/preload.cjs", additionalArguments: ["--pilsner-navigation"],
      },
    });
    try {
      await other.loadURL("pilsner-app://workspace/");
      return await other.webContents.executeJavaScript(`Promise.all([
        window.paseoDesktop.notification.isSupported(),
        window.paseoDesktop.notification.sendNotification("Unregistered window"),
      ])`);
    } finally {
      other.destroy();
    }
  });
  assert.deepEqual(unsupported, [false, false]);
  assert.equal(await first.evaluate(() => window.paseoDesktop.notification.sendNotification(" ")), false);
  console.log("PASS: An unregistered same-origin window and a blank notification are refused.");
} finally {
  if (application) await application.close();
  if (bus.exitCode === null && bus.signalCode === null) {
    const exited = once(bus, "exit");
    bus.kill();
    await exited;
  }
  lines.close();
  rmSync(root, { recursive: true, force: true });
}
