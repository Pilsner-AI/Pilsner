import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable] = process.argv.slice(2);
assert.ok(executable, "Pass the packaged Desktop executable");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-open-project-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const coldPath = join(root, "cold project");
const secondPath = join(root, "running project");
const pendingPath = join(root, "pending project");
const inAppPath = join(root, "in app project");
const file = join(root, "not-a-directory");
const readPending = page => page.evaluate(() => window.paseoDesktop.getPendingOpenProject());
const projectRow = (page, name) => page.locator('[data-testid^="sidebar-project-row-"]')
  .filter({ hasText: name, visible: true }).first();
const launchAgain = (...args) => execFileSync(executable, args, { env, cwd: root, timeout: 10000, stdio: "pipe" });
let application;
try {
  for (const dir of [home, coldPath, secondPath, pendingPath, inAppPath]) mkdirSync(dir, { mode: 0o700 });
  writeFileSync(file, "not a directory");
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });

  application = await _electron.launch({ executablePath: executable, args: [coldPath], env, timeout: 45000 });
  const first = await application.firstWindow();
  await projectRow(first, "cold project").waitFor();
  assert.equal(await readPending(first), null);
  console.log("PASS: cold launch opens the absolute directory in the packaged renderer.");

  const secondPending = application.waitForEvent("window", { timeout: 15000 });
  launchAgain("--open-project", secondPath);
  const second = await secondPending;
  await projectRow(second, "running project").waitFor();
  assert.equal(await readPending(second), null);
  console.log("PASS: a real second invocation opens the flagged directory in a new window.");

  // Hold the real HTML before React can consume the pending path.
  await application.evaluate(async ({ protocol, app }) => {
    const require = process.getBuiltinModule("module").createRequire(app.getAppPath() + "/renderer.cjs");
    const serve = await require("./renderer.cjs").assets(process.resourcesPath + "/app-dist");
    let holdNext = true;
    protocol.unhandle("pilsner-app");
    protocol.handle("pilsner-app", async request => {
      if (holdNext && new URL(request.url).pathname === "/") {
        holdNext = false;
        return new Response("<!doctype html><title>Pending project fixture</title>", {
          headers: { "content-type": "text/html; charset=utf-8" },
        });
      }
      return serve(request);
    });
  });
  const thirdPending = application.waitForEvent("window", { timeout: 15000 });
  launchAgain(pendingPath);
  const third = await thirdPending;
  await third.locator("title").waitFor({ state: "attached" });
  assert.equal(await third.title(), "Pending project fixture");
  assert.equal(await readPending(first), null);
  assert.equal(await readPending(second), null);
  assert.deepEqual(await application.evaluate(async ({ app, BrowserWindow }) => {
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
        window.paseoDesktop.getPendingOpenProject(),
        window.paseoDesktop.window.openNew().then(() => false, error => error.message.includes("request refused")),
        window.paseoDesktop.window.getCurrentWindow().isMaximized().then(() => false, error => error.message.includes("request refused")),
      ])`);
    } finally {
      other.destroy();
    }
  }), [null, true, true]);
  assert.equal(await readPending(third), pendingPath);
  assert.equal(await readPending(third), null);
  console.log("PASS: only the registered target window can consume its path, and consumption is one-time.");

  await application.evaluate(({ app }) => {
    app.smokeSecondInstances = 0;
    app.on("second-instance", () => app.smokeSecondInstances++);
  });
  for (const args of [["--open-project", file], [join(root, "missing")], ["cold project"]]) {
    launchAgain(...args);
  }
  for (let i = 0; i < 150; i++) {
    if (await application.evaluate(({ app }) => app.smokeSecondInstances) === 3) break;
    await delay(100);
  }
  assert.equal(await application.evaluate(({ app }) => app.smokeSecondInstances), 3);
  assert.equal(application.windows().length, 3);
  assert.equal(await readPending(third), null);
  console.log("PASS: file, missing and relative paths do not launch another project window.");

  await assert.rejects(first.evaluate(path => window.paseoDesktop.window.openNew({ pendingOpenProjectPath: path }), file),
    /Select an existing local directory/);
  const fourthPending = application.waitForEvent("window", { timeout: 15000 });
  await first.evaluate(path => window.paseoDesktop.window.openNew({ pendingOpenProjectPath: path }), inAppPath);
  const fourth = await fourthPending;
  await projectRow(fourth, "in app project").waitFor();
  assert.equal(await readPending(first), null);
  assert.equal(await readPending(fourth), null);
  await fourth.evaluate(() => {
    window.smokeResized = 0;
    window.paseoDesktop.window.getCurrentWindow().onResized(() => window.smokeResized++);
  });
  const nativeFourth = await application.browserWindow(fourth);
  await nativeFourth.evaluate(win => win.setSize(700, 580));
  await fourth.waitForFunction(() => window.smokeResized > 0);
  const state = await fourth.evaluate(async () => {
    const win = window.paseoDesktop.window.getCurrentWindow();
    return [await win.isMaximized(), await win.isFullscreen()];
  });
  assert.deepEqual(state, await nativeFourth.evaluate(win => [win.isMaximized(), win.isFullScreen()]));
  const closed = fourth.waitForEvent("close");
  void fourth.evaluate(() => window.paseoDesktop.window.getCurrentWindow().close()).catch(() => {});
  await closed;
  assert.equal(application.windows().length, 3);
  console.log("PASS: the renderer opens a project in its own native window, receives its resize, and closes only that window.");
} finally {
  if (application) await application.close();
  rmSync(root, { recursive: true, force: true });
}
