import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executablePath] = process.argv.slice(2);
assert.ok(executablePath, "Pass the packaged Desktop executable.");
const require = createRequire(import.meta.url);
const { _electron } = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-window-appearance-"));
const env = {
  ...process.env,
  PILSNER_HOME: join(root, "host"),
  PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"),
  XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
  EXPO_PUBLIC_PASEO_DEV_BUILD_LABEL: "disposable-branch",
};
delete env.PILSNER_DESKTOP_RENDERER;
delete env.PASEO_DESKTOP_WINDOW_CONTROLS;
let electron;
try {
  mkdirSync(env.PILSNER_HOME, { mode: 0o700 });
  electron = await _electron.launch({ executablePath, args: ["--ozone-platform=x11"], env, timeout: 45_000 });
  const first = await electron.firstWindow();
  const nativeWindow = await electron.browserWindow(first);
  assert.equal(await first.evaluate(() => window.paseoDesktop.windowChromeMode), "custom-linux");
  const xWindow = await nativeWindow.evaluate(win => win.getNativeWindowHandle().readUInt32LE());
  assert.match(execFileSync("xprop", ["-id", String(xWindow), "_MOTIF_WM_HINTS"], { encoding: "utf8" }),
    / = (?:0x)?2, (?:0x)?0, (?:0x)?0,/);
  await first.getByRole("button", { name: "Minimize window" }).first().waitFor({ state: "visible" });
  await first.getByRole("button", { name: "Maximize window" }).first().waitFor({ state: "visible" });
  const nextWindow = electron.waitForEvent("window");
  await first.evaluate(() => window.paseoDesktop.window.openNew());
  const second = await nextWindow;
  const closed = second.waitForEvent("close");
  await second.getByRole("button", { name: "Close window" }).first().click();
  await closed;
  assert.equal(first.isClosed(), false);
  console.log("PASS: frameless packaged Linux window renders caption buttons and closes only the selected window");
  const profile = await electron.evaluate(({ app }) => app.getPath("userData"));
  assert.ok(!readdirSync(profile).some(name => name.startsWith("icon-stamp-")));
  assert.match(execFileSync("xprop", ["-id", String(xWindow), "-len", "16", "-f", "_NET_WM_ICON", "32c", "_NET_WM_ICON"], { encoding: "utf8" }),
    / = [1-9]\d*, [1-9]\d*/);
  console.log("PASS: packaged Linux window retains its registered icon when a development label is present");
} finally {
  if (electron) await electron.close();
  rmSync(root, { recursive: true, force: true });
}
