import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable] = process.argv.slice(2);
assert.ok(executable && process.platform === "linux" && process.env.DISPLAY);
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-opener-"));
const bin = join(root, "bin");
const calls = join(root, "calls");
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "0", PILSNER_OPENER_TEST: calls,
  PATH: `${bin}:${process.env.PATH}`, XDG_CONFIG_HOME: join(root, "config"),
  XDG_CACHE_HOME: join(root, "cache"), XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const listCalls = () => existsSync(calls) ? readFileSync(calls, "utf8").trim().split("\n") : [];
const dialogWindow = () => {
  const tree = execFileSync("xwininfo", ["-root", "-tree"], { encoding: "utf8" });
  const line = tree.split("\n").find(line => line.includes('"Open External Link"'));
  return line && /^\s+(0x[0-9a-f]+)/.exec(line)?.[1];
};
async function waitFor(test, message) {
  for (let i = 0; i < 100; i++) {
    const result = await test();
    if (result) return result;
    await delay(100);
  }
  assert.fail(message);
}
function keys(windowId, ...symbols) {
  execFileSync("python3", ["-B", "-c", `
import ctypes as c, sys, time
x11, xtst = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = c.c_void_p
x11.XStringToKeysym.restype = c.c_ulong
display = c.c_void_p(x11.XOpenDisplay(None))
assert display.value is not None
x11.XSetInputFocus(display, c.c_ulong(int(sys.argv[1], 16)), 1, 0)
for symbol in sys.argv[2:]:
    if ':' in symbol:
        x, y = map(int, symbol.split(':'))
        xtst.XTestFakeMotionEvent(display, 0, x, y, 0)
        xtst.XTestFakeButtonEvent(display, 1, 1, 0)
        xtst.XTestFakeButtonEvent(display, 1, 0, 0)
    else:
        code = x11.XKeysymToKeycode(display, x11.XStringToKeysym(symbol.encode()))
        assert code
        xtst.XTestFakeKeyEvent(display, code, 1, 0)
        xtst.XTestFakeKeyEvent(display, code, 0, 0)
    x11.XSync(display, 0)
    time.sleep(0.1)
x11.XCloseDisplay(display)
`, windowId, ...symbols], { timeout: 5000 });
}
let application;
try {
  mkdirSync(bin);
  writeFileSync(join(bin, "xdg-open"), '#!/bin/sh\nprintf "%s\\n" "$1" >> "$PILSNER_OPENER_TEST"\n', { mode: 0o700 });
  const launch = async (options = {}) => {
    application = await _electron.launch({ executablePath: executable, env: { ...env, ...options }, timeout: 45000 });
    const page = await application.firstWindow();
    await page.waitForFunction(() => Boolean(window.paseoDesktop?.opener));
    return (method, arg) => page.evaluate(([method, arg]) => window.paseoDesktop.opener[method](arg), [method, arg]);
  };
  let invoke = await launch();
  const web = "https://example.test/external";
  const localApp = "pilsner-fixture://open/demo";
  assert.equal(await invoke("openUrl", web), true);
  await waitFor(() => listCalls().length === 1, "xdg-open did not receive the web link");
  assert.deepEqual(listCalls(), [web]);
  for (const candidate of ["file:///etc/hostname", "javascript:void(0)", "https://user:secret@example.test/", "pilsner-app://workspace/", "paseo://unknown"]) {
    assert.equal(await invoke("openUrl", candidate), false);
  }
  const canceled = invoke("openUrl", localApp);
  keys(await waitFor(dialogWindow, "No native consent dialog"), "Escape");
  assert.equal(await canceled, false);
  assert.deepEqual(listCalls(), [web]);
  assert.deepEqual(await invoke("listAllowedProtocols"), []);
  console.log("PASS: only safe web links dispatch immediately; blocked links and cancellation never reach the OS opener.");

  const allowed = invoke("openUrl", localApp);
  const dialogId = await waitFor(dialogWindow, "No native consent dialog");
  const details = execFileSync("xwininfo", ["-id", dialogId], { encoding: "utf8" });
  const [x, y, width, height] = ["Absolute upper-left X", "Absolute upper-left Y", "Width", "Height"]
    .map(label => Number(details.match(new RegExp(label + ":\\s+(-?\\d+)"))[1]));
  const point = (left, top) => `${x + Math.round(width * left)}:${y + Math.round(height * top)}`;
  // The Linux/X11 consent sheet puts the checkbox above the two action buttons.
  keys(dialogId, point(0.245, 0.497), point(0.75, 0.86));
  assert.equal(await allowed, true);
  await waitFor(() => listCalls().length === 2, "xdg-open did not receive the approved link");
  assert.deepEqual(listCalls(), [web, localApp]);
  assert.deepEqual(await invoke("listAllowedProtocols"), ["pilsner-fixture:"]);
  await application.close();
  invoke = await launch({ PILSNER_HOME: join(root, "other") });
  assert.deepEqual(await invoke("listAllowedProtocols"), []);
  await application.close();
  invoke = await launch();
  assert.deepEqual(await invoke("listAllowedProtocols"), ["pilsner-fixture:"]);
  const refused = await application.evaluate(async ({ app, BrowserWindow }, url) => {
    const other = new BrowserWindow({ show: false, webPreferences: {
      sandbox: true, contextIsolation: true, nodeIntegration: false,
      preload: app.getAppPath() + "/preload.cjs", additionalArguments: ["--pilsner-navigation"],
    } });
    try {
      await other.loadURL("pilsner-app://workspace/");
      return await other.webContents.executeJavaScript(`Promise.all([
        window.paseoDesktop.opener.openUrl(${JSON.stringify(url)}),
        window.paseoDesktop.opener.listAllowedProtocols(),
        window.paseoDesktop.opener.resetAllowedProtocols().then(() => false, error => error.message.includes("request refused")),
      ])`);
    } finally {
      other.destroy();
    }
  }, localApp);
  assert.deepEqual(refused, [false, [], true]);
  assert.deepEqual(await invoke("listAllowedProtocols"), ["pilsner-fixture:"]);
  await invoke("resetAllowedProtocols");
  assert.deepEqual(await invoke("listAllowedProtocols"), []);
  assert.deepEqual(listCalls(), [web, localApp]);
  console.log("PASS: profile consent survives restart, can be reset, and is unavailable to an unregistered renderer.");
} finally {
  if (application) await application.close();
  rmSync(root, { recursive: true, force: true });
}
