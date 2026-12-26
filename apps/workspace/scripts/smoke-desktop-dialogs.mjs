import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable] = process.argv.slice(2);
assert.ok(executable && process.platform === "linux" && process.env.DISPLAY);
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-native-dialogs-"));
const env = {
  ...process.env, PILSNER_HOME: join(root, "host"), PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
let app;
try {
  app = await _electron.launch({ executablePath: executable, env, timeout: 40000 });
  const page = await app.firstWindow();
  await page.locator("#root").waitFor();
  const waitDialog = async title => {
    for (let i = 0; i < 100; i++) {
      const tree = execFileSync("xwininfo", ["-root", "-tree"], { encoding: "utf8" });
      const line = tree.split("\n").find(line => line.includes('"' + title + '"'));
      const id = line && /^\s+(0x[0-9a-f]+)/.exec(line)?.[1];
      if (id && /^\s*Map State: IsViewable$/m.test(execFileSync("xwininfo", ["-id", id],
        { encoding: "utf8" }))) return id;
      await delay(100);
    }
    assert.fail(`Native dialog did not appear: ${title}`);
  };
  const key = (windowId, symbol) => execFileSync("python3", ["-B", "-c", `
import ctypes as c, sys
x11, xtst = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = c.c_void_p
x11.XStringToKeysym.restype = c.c_ulong
display = c.c_void_p(x11.XOpenDisplay(None))
assert display.value is not None
x11.XSetInputFocus(display, c.c_ulong(int(sys.argv[1], 16)), 1, 0)
code = x11.XKeysymToKeycode(display, x11.XStringToKeysym(sys.argv[2].encode()))
assert code
xtst.XTestFakeKeyEvent(display, code, 1, 0)
xtst.XTestFakeKeyEvent(display, code, 0, 0)
x11.XSync(display, 0)
x11.XCloseDisplay(display)
`, windowId, symbol], { timeout: 5000 });
  const invoke = (method, ...args) => page.evaluate(([method, args]) =>
    window.paseoDesktop.dialog[method](...args), [method, args]);
  const accept = invoke("ask", "Confirm this test", { title: "Pilsner dialog accept", okLabel: "Continue" });
  key(await waitDialog("Pilsner dialog accept"), "Return");
  assert.equal(await accept, true);
  const refuse = invoke("ask", "Cancel this test", { title: "Pilsner dialog cancel" });
  key(await waitDialog("Pilsner dialog cancel"), "Escape");
  assert.equal(await refuse, false);
  const checked = invoke("askWithCheckbox", "Remember fixture choice", {
    title: "Pilsner dialog checkbox", checkboxChecked: true, checkboxLabel: "Remember",
  });
  key(await waitDialog("Pilsner dialog checkbox"), "Return");
  assert.deepEqual(await checked, { confirmed: true, dontAskAgain: true });
  const picker = invoke("open", { title: "Pilsner directory picker", directory: true, defaultPath: root });
  key(await waitDialog("Pilsner directory picker"), "Escape");
  assert.equal(await picker, null);
  const refused = await app.evaluate(async ({ BrowserWindow, app }) => {
    const { join } = process.getBuiltinModule("path");
    const other = new BrowserWindow({
      show: false,
      webPreferences: {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        preload: join(app.getAppPath(), "preload.cjs"), additionalArguments: ["--pilsner-navigation"],
      },
    });
    try {
      await other.loadURL("pilsner-app://workspace/");
      return await other.webContents.executeJavaScript(
        'window.paseoDesktop.dialog.ask("unregistered").then(() => false, error => error.message.includes("request refused"))',
      );
    } finally {
      other.destroy();
    }
  });
  assert.equal(refused, true);
  console.log("PASS: native confirmation, cancellation, checkbox, directory picker and refusal of an unregistered renderer.");
} finally {
  if (app) await app.close();
  rmSync(root, { recursive: true, force: true });
}
