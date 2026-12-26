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
assert.ok(executable && binary && process.platform === "linux" && process.env.DISPLAY,
  "Run with the packaged Desktop and its CLI under Linux/X11");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-window-state-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
let application, separate;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 30000, encoding: "utf8" }));
const open = (overrides = {}) => _electron.launch({
  executablePath: executable, env: { ...env, ...overrides }, timeout: 45000,
});
const waitFor = async (test, message) => {
  for (let i = 0; i < 100; i++) {
    if (await test()) return;
    await delay(100);
  }
  assert.fail(message);
};
async function nativeId(window) {
  await waitFor(() => window.evaluate(win => win.isVisible()), "the native window is visible");
  return window.evaluate(win => {
    win.focus();
    return win.getNativeWindowHandle().readUInt32LE();
  });
}
async function keys(window, ...symbols) {
  const id = await nativeId(window);
  execFileSync("python3", ["-B", "-c", `
import ctypes as c, sys
x11, xtst = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = c.c_void_p
display = c.c_void_p(x11.XOpenDisplay(None))
assert display.value is not None
x11.XSetInputFocus(display, c.c_ulong(int(sys.argv[1])), 1, 0)
x11.XStringToKeysym.restype = c.c_ulong
keycodes = [x11.XKeysymToKeycode(display, x11.XStringToKeysym(name.encode())) for name in sys.argv[2:]]
assert all(keycodes)
for key in keycodes:
    xtst.XTestFakeKeyEvent(display, key, 1, 0)
for key in reversed(keycodes):
    xtst.XTestFakeKeyEvent(display, key, 0, 0)
x11.XSync(display, 0)
x11.XCloseDisplay(display)
`, String(id), ...symbols], { timeout: 5000 });
}
const visits = new Map();
const fixture = createServer((request, response) => {
  visits.set(request.url, (visits.get(request.url) ?? 0) + 1);
  response.setHeader("Content-Type", "text/html");
  response.end(`<title>Fixture ${request.url === "/one" ? "One" : "Two"}</title>`);
});
const bounds = { x: 70, y: 90, width: 920, height: 640 };
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  application = await open();
  let first = await application.firstWindow();
  await first.locator("#root").waitFor();
  let firstWindow = await application.browserWindow(first);
  await waitFor(() => firstWindow.evaluate(win => win.isVisible()), "the first window is shown");
  const profile = await application.evaluate(({ app }) => app.getPath("userData"));
  assert.match(profile, /\/Pilsner\/profiles\/[a-f0-9]{64}$/);
  const stateFile = join(profile, "window-state.json");
  const saved = () => {
    try { return JSON.parse(readFileSync(stateFile, "utf8")); } catch { return null; }
  };
  const xprop = execFileSync("xprop", ["-id", String(await nativeId(firstWindow)), "WM_CLASS"],
    { encoding: "utf8" });
  assert.match(xprop, /"app\.pilsner\.desktop"/i);
  await firstWindow.evaluate((win, value) => win.setSize(value.width, value.height), bounds);
  await waitFor(() => firstWindow.evaluate((win, width) => win.getBounds().width === width, bounds.width),
    "the native resize settles");
  await firstWindow.evaluate((win, value) => win.setPosition(value.x, value.y), bounds);
  await waitFor(() => saved()?.bounds?.y === bounds.y, "the window saves while still running");
  assert.deepEqual(saved(), { version: 1, bounds: { ...bounds, maximized: false } });

  await keys(firstWindow, "Control_L", "equal");
  await waitFor(() => firstWindow.evaluate(win => win.webContents.getZoomLevel() > 0),
    "native Zoom In reaches the focused window");
  await first.evaluate(() => window.paseoDesktop.menu.setCapturingShortcut(true));
  assert.equal(await application.evaluate(({ Menu }) =>
    Menu.getApplicationMenu().getMenuItemById("zoom-out").enabled), false);
  await keys(firstWindow, "Control_L", "r");
  await first.locator("#root").waitFor();
  await waitFor(() => application.evaluate(({ Menu }) =>
    Menu.getApplicationMenu().getMenuItemById("zoom-out").enabled), "reload clears shortcut capture");
  await keys(firstWindow, "Control_L", "0");
  await waitFor(() => firstWindow.evaluate(win => win.webContents.getZoomLevel() === 0),
    "native Actual Size resets zoom");
  console.log("PASS: native View accelerators zoom, reload, reset, and suspend zoom during capture.");

  const pending = application.waitForEvent("window", { timeout: 15000 });
  await keys(firstWindow, "Control_L", "Shift_L", "n");
  const auxiliary = await pending;
  await auxiliary.locator("#root").waitFor();
  const auxiliaryWindow = await application.browserWindow(auxiliary);
  await auxiliaryWindow.evaluate(win => win.setBounds({ x: 10, y: 20, width: 700, height: 560 }));
  await keys(auxiliaryWindow, "Control_L", "w");
  await waitFor(() => auxiliary.isClosed(), "native Close Window closes the auxiliary");
  assert.deepEqual(saved(), { version: 1, bounds: { ...bounds, maximized: false } });
  console.log("PASS: native New Window and Close Window leave the primary geometry untouched.");

  await application.close();
  application = await open();
  first = await application.firstWindow();
  firstWindow = await application.browserWindow(first);
  assert.deepEqual(await firstWindow.evaluate(win => win.getNormalBounds()), bounds);

  fixture.listen(0, "127.0.0.1");
  await once(fixture, "listening");
  const url = name => `http://127.0.0.1:${fixture.address().port}/${name}`;
  const project = join(root, "Orchard");
  mkdirSync(project);
  cli("workspace", "create", project);
  await first.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Orchard", visible: true }).first().click();
  const address = first.getByRole("textbox", { name: "Browser URL" }).filter({ visible: true }).first();
  for (const name of ["one", "two"]) {
    const guests = first.locator("webview[data-registered-partition]");
    const nextGuest = await guests.count();
    await first.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().click();
    await first.getByRole("menuitem", { name: /Browser/i }).first().click();
    await guests.nth(nextGuest).waitFor({ state: "attached" });
    await address.fill(url(name));
    await address.press("Enter");
    await waitFor(() => (visits.get("/" + name) ?? 0) > 0, "the guest loads its page");
  }
  await address.focus();
  await keys(firstWindow, "Alt_L", "Shift_L", "bracketleft");
  await waitFor(async () => await address.inputValue() === url("one"),
    "Alt+Shift+[ selects the previous browser tab");
  await address.focus();
  await keys(firstWindow, "Alt_L", "Shift_L", "bracketright");
  await waitFor(async () => await address.inputValue() === url("two"),
    "Alt+Shift+] selects the next browser tab");
  console.log("PASS: physical Alt+Shift+bracket shortcuts switch workspace browser tabs.");
  const previousVisits = visits.get("/two");
  const originalUrl = first.url();
  await keys(firstWindow, "Control_L", "Shift_L", "r");
  await waitFor(() => visits.get("/two") > previousVisits, "Force Reload reaches the selected guest");
  assert.equal(first.url(), originalUrl);
  console.log("PASS: native Force Reload reloads the selected browser guest inside the app window.");

  await application.close();
  application = await open();
  const reopened = await application.browserWindow(await application.firstWindow());
  assert.deepEqual(await reopened.evaluate(win => win.getNormalBounds()), bounds);
  separate = await open({ PILSNER_HOME: join(root, "other"), PILSNER_DESKTOP_LOCAL: "0" });
  const other = await separate.browserWindow(await separate.firstWindow());
  assert.notEqual(await separate.evaluate(({ app }) => app.getPath("userData")), profile);
  assert.notDeepEqual(await other.evaluate(win => win.getNormalBounds()), bounds);
  console.log("PASS: full relaunch restores bounds; a concurrent separate Pilsner profile starts independently.");

  await application.close();
  application = undefined;
  writeFileSync(stateFile, JSON.stringify({
    version: 1, bounds: { x: 50000, y: -40000, width: 20000, height: 40000, maximized: false },
  }));
  application = await open();
  const clamped = await application.browserWindow(await application.firstWindow());
  const workArea = await application.evaluate(({ screen }) => screen.getPrimaryDisplay().workArea);
  const actual = await clamped.evaluate(win => win.getNormalBounds());
  assert.ok(actual.width <= workArea.width && actual.width >= workArea.width - 2);
  assert.ok(actual.height <= workArea.height && actual.height >= workArea.height - 2);
  assert.ok(actual.x >= workArea.x && actual.x < workArea.x + workArea.width);
  assert.ok(actual.y >= workArea.y && actual.y < workArea.y + workArea.height);
  console.log("PASS: an off-screen saved position and oversized bounds are recovered onto the current display.");
} finally {
  if (separate) await separate.close();
  if (application) await application.close();
  try { cli("daemon", "stop"); } catch {}
  fixture.close();
  rmSync(root, { recursive: true, force: true });
}
