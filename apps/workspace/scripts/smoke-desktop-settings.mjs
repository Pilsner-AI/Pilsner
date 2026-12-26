import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { appendFileSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable] = process.argv.slice(2);
assert.ok(executable && process.platform === "linux", "Pass the unpacked Linux Desktop executable");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-settings-"));
const env = {
  ...process.env, PILSNER_DESKTOP_LOCAL: "0", XDG_CONFIG_HOME: join(root, "config"),
  XDG_CACHE_HOME: join(root, "cache"), XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const applications = new Set();
async function launch(name) {
  const home = join(root, name);
  const application = await _electron.launch({ executablePath: executable, timeout: 45000,
    env: { ...env, PILSNER_HOME: home },
  });
  applications.add(application);
  const page = await application.firstWindow();
  await page.waitForFunction(() => Boolean(window.paseoDesktop?.invoke));
  const invoke = (command, args) => page.evaluate(([command, args]) => window.paseoDesktop.invoke(command, args), [command, args]);
  const profile = join(env.XDG_CONFIG_HOME, "Pilsner", "profiles", createHash("sha256")
    .update(home).digest("hex"));
  return { application, invoke, profile, config: join(profile, "desktop-settings.json") };
}
const defaults = {
  releaseChannel: "stable", updates: { mode: "automatic" }, notifications: { playSound: true },
  daemon: { manageBuiltInDaemon: true, keepRunningAfterQuit: false },
};
try {
  const a = await launch("home-a");
  assert.deepEqual(await a.invoke("get_desktop_settings"), defaults);
  const sandbox = await a.invoke("desktop_sandbox_diagnostics");
  assert.deepEqual(sandbox, {
    enabled: false,
    reason: env.ELECTRON_DISABLE_SANDBOX ? "requested by ELECTRON_DISABLE_SANDBOX" : "requested by --no-sandbox",
  });
  const log = await a.invoke("desktop_app_logs");
  assert.equal(log.logPath, join(a.profile, "desktop.log"));
  assert.match(log.contents, /Desktop renderer ready/);
  assert.equal(statSync(log.logPath).mode & 0o777, 0o600);
  const migrate = "migrate_legacy_desktop_settings";
  const imported = { releaseChannel: "beta", manageBuiltInDaemon: false };
  const migrated = await a.invoke(migrate, imported);
  assert.equal(migrated.releaseChannel, "beta");
  assert.equal(migrated.daemon.manageBuiltInDaemon, false);
  assert.deepEqual(await a.invoke(migrate, { releaseChannel: "stable", manageBuiltInDaemon: true }), migrated);
  const patched = await a.invoke("patch_desktop_settings", {
    updates: { mode: "notify" }, notifications: { playSound: false }, daemon: { keepRunningAfterQuit: true },
  });
  assert.deepEqual(patched, {
    releaseChannel: "beta", updates: { mode: "notify" }, notifications: { playSound: false },
    daemon: { manageBuiltInDaemon: false, keepRunningAfterQuit: true },
  });
  assert.deepEqual(JSON.parse(readFileSync(a.config, "utf8")).settings, patched);
  assert.equal(statSync(a.config).mode & 0o777, 0o600);
  await assert.rejects(a.invoke("constructor"), /unavailable/);
  console.log("PASS: native defaults, one-time migration, typed preference patches, and private settings file.");

  const b = await launch("home-b");
  assert.notEqual((await b.invoke("desktop_app_logs")).logPath, log.logPath);
  assert.notEqual(b.config, a.config);
  assert.deepEqual(await b.invoke("get_desktop_settings"), defaults);
  await b.invoke("patch_desktop_settings", { updates: { mode: "off" } });
  assert.deepEqual(await a.invoke("get_desktop_settings"), patched);
  await a.application.close();
  applications.delete(a.application);
  appendFileSync(log.logPath, "x".repeat(64 * 1024));
  const restarted = await launch("home-a");
  assert.deepEqual(await restarted.invoke("get_desktop_settings"), patched);
  assert.equal((await restarted.invoke("desktop_app_logs")).contents.split("\n").length, 1);
  assert.ok(statSync(log.logPath + ".previous").size > 64 * 1024);
  assert.equal((await b.invoke("get_desktop_settings")).updates.mode, "off");
  console.log("PASS: separate homes stay isolated on the same XDG profile root, including after restart.");

  const unregistered = await restarted.application.evaluate(async ({ app, BrowserWindow }) => {
    const other = new BrowserWindow({
      show: false,
      webPreferences: {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        preload: app.getAppPath() + "/preload.cjs", additionalArguments: ["--pilsner-navigation"],
      },
    });
    try {
      await other.loadURL("pilsner-app://workspace/");
      return await other.webContents.executeJavaScript(`Promise.allSettled([
        window.paseoDesktop.invoke("get_desktop_settings"),
        window.paseoDesktop.invoke("patch_desktop_settings", { releaseChannel: "stable" }),
        window.paseoDesktop.invoke("desktop_sandbox_diagnostics"),
        window.paseoDesktop.invoke("desktop_app_logs"),
      ]).then(results => results.map(result => result.reason?.message.includes("request refused")))`);
    } finally {
      other.destroy();
    }
  });
  assert.deepEqual(unregistered, [true, true, true, true]);
  assert.deepEqual(await restarted.invoke("get_desktop_settings"), patched);
  console.log("PASS: an unregistered renderer at the app origin cannot read or change native preferences.");
  console.log("PASS: the registered renderer reports why Chromium sandboxing is disabled.");
  console.log("PASS: launcher logs rotate, stay private within the profile, and are refused to unregistered renderers.");
} finally {
  await Promise.allSettled([...applications].map(application => application.close()));
  rmSync(root, { recursive: true, force: true });
}
