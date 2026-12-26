import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable, binary] = process.argv.slice(2);
assert.ok(executable && binary);
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-windows-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  env, timeout: 30000, encoding: "utf8",
}));
const endpoint = () => JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
let visits = 0;
const otherOrigin = createServer((_req, res) => { visits++; res.end("Untrusted fixture"); });
let app;
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  otherOrigin.listen(0, "127.0.0.1");
  await once(otherOrigin, "listening");
  const external = `http://127.0.0.1:${otherOrigin.address().port}/other`;
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const first = await app.firstWindow();
  first.setDefaultTimeout(15000);
  await first.locator("#root").waitFor();
  const initial = endpoint();
  const marker = join(root, "Orchard");
  mkdirSync(marker);
  cli("workspace", "create", marker);
  const row = page => page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Orchard", visible: true }).first();
  await row(first).click();
  await first.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().waitFor();
  const next = app.waitForEvent("window", { timeout: 15000 });
  if (process.platform === "linux") {
    const nativeWindow = await app.browserWindow(first);
    const x11Id = await nativeWindow.evaluate(window => {
      window.focus();
      return window.getNativeWindowHandle().readUInt32LE();
    });
    execFileSync("python3", ["-B", "-c", `
import ctypes as c, sys
x11, xtst = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = c.c_void_p
display = c.c_void_p(x11.XOpenDisplay(None))
assert display.value is not None
x11.XSetInputFocus(display, c.c_ulong(int(sys.argv[1])), 1, 0)
keys = [x11.XKeysymToKeycode(display, key) for key in (0xffe3, 0xffe1, ord("n"))]
for key in keys:
    xtst.XTestFakeKeyEvent(display, key, 1, 0)
for key in reversed(keys):
    xtst.XTestFakeKeyEvent(display, key, 0, 0)
x11.XSync(display, 0)
x11.XCloseDisplay(display)
`, String(x11Id)], { timeout: 5000 });
  } else {
    await first.keyboard.press(process.platform === "darwin" ? "Meta+Shift+N" : "Control+Shift+N");
  }
  const second = await next;
  await row(second).waitFor({ timeout: 15000 });
  assert.equal(endpoint().pid, initial.pid);
  await second.close();
  assert.equal(app.windows().length, 1);
  console.log("PASS: the native shortcut opens an independent window on the same host.");

  const current = first.url();
  await first.evaluate(url => {
    const frame = document.createElement("iframe");
    frame.src = url;
    document.body.append(frame);
    window.open(url);
    location.assign(url);
  }, external);
  await delay(350);
  assert.equal(first.url(), current);
  assert.equal(app.windows().length, 1);
  assert.equal(visits, 0);
  console.log("PASS: the renderer blocks cross-origin popups, frame navigation, and top-level navigation.");

  await first.evaluate(() => localStorage.setItem("renderer-recovery-fixture", "keep"));
  const sameWindow = await app.browserWindow(first);
  await sameWindow.evaluate(window => {
    window.__smokeLoads = 0;
    window.__smokeCrashes = 0;
    window.webContents.on("did-finish-load", () => window.__smokeLoads++);
    window.webContents.on("render-process-gone", () => window.__smokeCrashes++);
  });
  const crash = () => sameWindow.evaluate(window => window.webContents.forcefullyCrashRenderer());
  // Playwright retires its page handle on crash; query the recovered window from Electron.
  const read = source => sameWindow.evaluate((window, script) =>
    window.webContents.executeJavaScript(script), source);
  const liveWorkspace = name => read(`Array.from(
    document.querySelectorAll('[data-testid^="sidebar-workspace-row-"]')
  ).some(row => row.textContent.includes(${JSON.stringify(name)}) && row.getClientRects().length)`);
  const waitFor = async (check, message) => {
    for (let i = 0; i < 150; i++) {
      if (await check()) return;
      await delay(100);
    }
    assert.fail(message);
  };
  await crash();
  await waitFor(() => sameWindow.evaluate(window => window.__smokeLoads === 1),
    "the same window loads after losing its renderer");
  await waitFor(() => liveWorkspace("Orchard"), "the recovered window displays the workspace");
  assert.equal(await read('localStorage.getItem("renderer-recovery-fixture")'), "keep");
  assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().length), 1);
  console.log("PASS: the packaged window reloads after renderer loss and keeps profile state.");

  cli("daemon", "restart", "--listen", "127.0.0.1:0");
  const moved = endpoint();
  assert.equal(moved.serverId, initial.serverId);
  assert.notEqual(moved.pid, initial.pid);
  assert.notEqual(moved.listen, initial.listen);
  const after = join(root, "AfterRestart");
  mkdirSync(after);
  cli("workspace", "create", after);
  await waitFor(() => read(`window.pilsnerLocalHost.current() === ${JSON.stringify(moved.listen)}`),
    "the recovered renderer switches to the new endpoint");
  await waitFor(() => liveWorkspace("AfterRestart"), "the recovered window displays live workspaces");
  assert.equal(await read(`window.pilsnerLocalHost.ticket(${JSON.stringify(initial.listen)})`), null);
  const log = await read('window.paseoDesktop.invoke("desktop_app_logs")');
  assert.match(log.contents, /Reloading renderer/);
  assert.match(log.contents, /Local host endpoint changed/);
  console.log("PASS: a live window follows the restarted host and refuses the old endpoint.");

  for (const attempt of [2, 3]) {
    await crash();
    await waitFor(() => sameWindow.evaluate((window, count) => window.__smokeLoads === count, attempt),
      "the same window loads again within the recovery budget");
  }
  await crash();
  await waitFor(() => sameWindow.evaluate(window => window.__smokeCrashes === 4),
    "Electron observes the fourth renderer loss");
  await delay(1000);
  assert.equal(await sameWindow.evaluate(window => window.__smokeLoads), 3);
  console.log("PASS: the fourth renderer loss within one minute does not reload the window.");
} finally {
  if (app) await app.close();
  try { cli("daemon", "stop"); } catch {}
  otherOrigin.close();
  rmSync(root, { recursive: true, force: true });
}
