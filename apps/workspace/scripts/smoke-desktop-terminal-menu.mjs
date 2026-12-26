import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable, binary] = process.argv.slice(2);
assert.ok(executable && binary && process.platform === "linux" && process.env.DISPLAY,
  "Pass packaged Desktop and CLI under Linux/X11");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-native-terminal-menu-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1", SHELL: "/bin/bash",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 30000, encoding: "utf8" }));
const waitFor = async (test, message) => {
  for (let i = 0; i < 100; i++) {
    if (await test()) return;
    await delay(100);
  }
  assert.fail(message);
};
function keys(id, ...symbols) {
  execFileSync("python3", ["-B", "-c", `
import ctypes as c, sys
x11, xtst = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = c.c_void_p
display = c.c_void_p(x11.XOpenDisplay(None))
assert display.value is not None
if int(sys.argv[1]):
    x11.XSetInputFocus(display, c.c_ulong(int(sys.argv[1])), 1, 0)
x11.XStringToKeysym.restype = c.c_ulong
codes = [x11.XKeysymToKeycode(display, x11.XStringToKeysym(key.encode())) for key in sys.argv[2:]]
assert all(codes)
for code in codes:
    xtst.XTestFakeKeyEvent(display, code, 1, 0)
for code in reversed(codes):
    xtst.XTestFakeKeyEvent(display, code, 0, 0)
x11.XSync(display, 0)
x11.XCloseDisplay(display)
`, String(id), ...symbols], { timeout: 5000 });
}

let app;
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const page = await app.firstWindow();
  page.on("pageerror", error => console.error(error.message));
  page.setDefaultTimeout(15000);
  await page.locator("#root").waitFor();
  const window = await app.browserWindow(page);
  await waitFor(() => window.evaluate(win => win.isVisible()), "the native window is visible");
  const id = await window.evaluate(win => {
    win.focus();
    return win.getNativeWindowHandle().readUInt32LE();
  });
  const project = join(root, "Orchard");
  mkdirSync(project);
  cli("workspace", "create", project);
  try {
    await page.locator('[data-testid^="sidebar-workspace-row-"]')
      .filter({ hasText: "Orchard", visible: true }).first().click();
    await page.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().waitFor();
  } catch (error) {
    console.error(page.url(), await page.locator("body").innerText());
    throw error;
  }
  keys(id, "Control_L", "Shift_L", "grave");
  const terminal = page.getByTestId("terminal-surface").filter({ visible: true }).first();
  const input = terminal.locator(".xterm-helper-textarea");
  await input.waitFor();
  const buffer = () => page.evaluate(() => {
    const active = window.__paseoTerminal?.buffer.active;
    return active ? Array.from({ length: active.length }, (_, i) =>
      active.getLine(i)?.translateToString(true)).join("\n") : "";
  });
  const waitForText = text => waitFor(async () => (await buffer()).includes(text), "PTY output: " + text);
  const run = async command => {
    await input.focus();
    await page.keyboard.insertText(command);
    await input.press("Enter");
  };
  await run("printf '\\n%s%s\\n' 'PILSNER_' 'SELECTION'");
  const marker = "PILSNER_SELECTION";
  await waitForText(marker);
  console.log("PASS: native Ctrl+Shift+backquote opens a real workspace PTY.");

  const nativeMenu = () => app.evaluate(({ app }) => app.smokeTerminalMenu?.items
    .map(({ label, enabled }) => ({ label, enabled })) ?? null);
  const closeMenu = () => app.evaluate(({ app }) => {
    app.smokeTerminalMenu?.closePopup();
    app.smokeTerminalMenu = null;
  });
  await app.evaluate(({ app, Menu }) => {
    const popup = Menu.prototype.popup;
    Menu.prototype.popup = function (...args) {
      if (this.getMenuItemById("terminal-copy")) app.smokeTerminalMenu = this;
      return popup.apply(this, args);
    };
  });
  const context = async () => {
    await terminal.locator(".xterm-screen").click({ button: "right", position: { x: 80, y: 40 } });
    await waitFor(async () => Boolean(await nativeMenu()), "Electron opened its native terminal popup");
    return nativeMenu();
  };
  const clipboard = () => app.evaluate(({ clipboard }) => clipboard.readText());
  const clip = value => app.evaluate(({ clipboard }, text) => clipboard.writeText(text), value);
  assert.deepEqual(await context(), [{ label: "Copy", enabled: false }, { label: "Paste", enabled: true }]);
  await closeMenu();

  const selectMarker = () => page.evaluate(text => {
    const terminal = window.__paseoTerminal;
    for (let row = 0; row < terminal.buffer.active.length; row++) {
      const column = terminal.buffer.active.getLine(row)?.translateToString(true).indexOf(text) ?? -1;
      if (column >= 0) {
        terminal.select(column, row, text.length);
        return terminal.getSelection();
      }
    }
    return "";
  }, marker);
  assert.equal(await selectMarker(), marker);
  assert.deepEqual(await context(), [{ label: "Copy", enabled: true }, { label: "Paste", enabled: true }]);
  keys(0, "Down");
  keys(0, "Return");
  await waitFor(async () => await clipboard() === marker, "native Copy copies xterm's selection");
  await closeMenu();
  await page.evaluate(() => window.__paseoTerminal.clearSelection());
  await clip("printf '\\n%s%s\\n' 'NATIVE_' 'PASTE'");
  await context();
  keys(0, "Down");
  keys(0, "Return");
  await waitFor(async () => (await buffer()).includes("'NATIVE_' 'PASTE'"), "native Paste enters text");
  keys(id, "Return");
  await waitForText("NATIVE_PASTE");
  await closeMenu();
  console.log("PASS: native terminal context menu disables empty Copy and copies/pastes through the system clipboard.");

  await input.focus();
  const keyboardCommand = "printf '\\n%s%s\\n' 'KEYBOARD_' 'PASTE'";
  await clip(keyboardCommand);
  assert.equal(await clipboard(), keyboardCommand);
  keys(id, "Control_L", "v");
  await waitFor(async () => (await buffer()).includes("'KEYBOARD_' 'PASTE'"), "Ctrl+V enters text");
  keys(id, "Return");
  await waitForText("KEYBOARD_PASTE");
  assert.equal(await selectMarker(), marker);
  await input.focus();
  keys(id, "Control_L", "c");
  await waitFor(async () => await clipboard() === marker, "physical Ctrl+C copies selected text");
  await page.evaluate(() => window.__paseoTerminal.clearSelection());
  writeFileSync(join(project, "interrupt.py"), `import signal
def interrupted(*_):
    print("INTERRUPT_SIGNAL", flush=True)
    raise SystemExit(0)
signal.signal(signal.SIGINT, interrupted)
print("WAITING_SIGNAL", flush=True)
signal.pause()
`);
  await run("python3 -B interrupt.py");
  await waitForText("WAITING_SIGNAL");
  await input.focus();
  keys(id, "Control_L", "c");
  try { await waitForText("INTERRUPT_SIGNAL"); }
  catch (error) {
    console.error((await buffer()).slice(-700));
    throw error;
  }
  console.log("PASS: physical Ctrl+C copies selections, Ctrl+V pastes, and unselected Ctrl+C reaches the PTY as interrupt.");

  await input.focus();
  keys(id, "Control_L", "f");
  const find = page.getByRole("textbox", { name: "Find in pane", exact: true }).filter({ visible: true });
  await find.waitFor();
  await find.fill("ordinary field copy");
  await find.selectText();
  keys(id, "Control_L", "c");
  await waitFor(async () => await clipboard() === "ordinary field copy",
    "physical Ctrl+C still copies in an ordinary text field");
  console.log("PASS: Ctrl+F stays local to terminal Find, and standard text fields still copy normally.");
} finally {
  if (app) await app.close();
  try { cli("daemon", "stop"); } catch {}
  rmSync(root, { recursive: true, force: true });
}
