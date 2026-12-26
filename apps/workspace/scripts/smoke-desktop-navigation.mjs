import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const [executable, binary] = process.argv.slice(2);
assert.ok(executable && binary, "Pass the packaged Desktop executable and its CLI");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-navigation-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 30000, encoding: "utf8" }));
const openLink = url => execFileSync(executable, [url], { env, timeout: 10000, stdio: "pipe" });
const pathname = page => new URL(page.url()).pathname;
const route = async (page, path) => {
  try {
    await page.waitForURL(url => url.pathname === path, { timeout: 15000 });
  } catch (error) {
    throw new Error(`Expected ${path}, at ${pathname(page)}`, { cause: error });
  }
};
const waitFor = async (test, message) => {
  for (let i = 0; i < 150; i++) {
    if (await test()) return;
    await delay(100);
  }
  assert.fail(message);
};
let application;
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      codex: {
        command: "/usr/bin/python3",
        args: ["-B", fileURLToPath(new URL("./browser-provider-fixture.py", import.meta.url)), root],
        probe: false, models: [{ id: "fixture", label: "Synthetic model", isDefault: true }],
        defaultModel: "fixture",
      },
    },
  }), { mode: 0o600 });
  application = await _electron.launch({
    executablePath: executable, args: ["pilsner://settings/about"], env, timeout: 45000,
  });
  const first = await application.firstWindow();
  await route(first, "/settings/about");
  console.log("PASS: a cold launch finds the internal link and opens it after React subscribes.");

  const { serverId } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
  const project = join(root, "Orchard");
  mkdirSync(project);
  const workspace = cli("workspace", "create", project);
  const agent = cli("rpc", "agent.create", JSON.stringify({
    workspaceId: workspace.id, provider: "codex", title: "Open this linked agent",
  }));
  // The sidebar proves the daemon-backed workspace catalog is ready.
  await first.evaluate(() => window.open("pilsner://new"));
  await route(first, "/new");
  await first.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Orchard", visible: true }).first().waitFor();
  await first.evaluate(() => window.open("pilsner://settings/about"));
  await route(first, "/settings/about");
  await application.evaluate(({ app }) => {
    app.smokeSecondInstances = 0;
    app.on("second-instance", () => app.smokeSecondInstances++);
  });
  openLink(`pilsner://h/${serverId}/workspace/${workspace.id}`);
  const workspacePath = `/h/${serverId}/workspace/${workspace.id}`;
  await route(first, workspacePath);
  await first.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().waitFor();
  openLink(`pilsner://h/${serverId}/agent/${agent.id}`);
  await first.getByRole("textbox", { name: "Message agent..." }).first().waitFor();
  await first.getByText("Open this linked agent", { exact: true }).first().waitFor();
  assert.equal(application.windows().length, 1);
  console.log("PASS: real second invocations open the linked workspace and agent in the running window.");

  await first.evaluate(() => window.open("paseo://settings/general"));
  await route(first, "/settings/general");
  await first.evaluate(() => window.location.assign("pilsner://settings/sidebar"));
  await route(first, "/settings/sidebar");
  await first.evaluate(() => window.open("pilsner://settings/general"));
  await route(first, "/settings/general");
  const invalidUrls = [
    "https://example.invalid/settings/about", "pilsner://settings/about?x=1",
    "pilsner://settings/about#", "pilsner://pair#offer=untrusted",
    "pilsner://user@settings/about", "pilsner://settings:42/about",
    "pilsner://settings/general/../about", "pilsner://h/srv/agent/a%2Fb",
    "pilsner-app://workspace/settings/about", "pilsner://settings/not-a-section",
  ];
  for (const url of invalidUrls) {
    openLink(url);
  }
  await waitFor(() => application.evaluate(({ app }, expected) =>
    app.smokeSecondInstances === expected, 2 + invalidUrls.length),
  "the first instance receives every invalid argument");
  await first.evaluate(() => window.open("pilsner://pair#offer=untrusted"));
  assert.equal(pathname(first), "/settings/general");
  assert.equal(application.windows().length, 1);
  console.log("PASS: legacy in-app links stay inside the window; malformed and untrusted URLs stay inert.");

  // Defer the renderer bundle, leaving the real HTML free to paint and the
  // native window available for focus before React subscribes.
  await application.evaluate(async ({ protocol, app }, path) => {
    const require = process.getBuiltinModule("module").createRequire(path);
    const { assets } = require(path);
    const serve = await assets(process.resourcesPath + "/app-dist");
    app.smokeGate = { mode: null, recover: null };
    protocol.unhandle("pilsner-app");
    protocol.handle("pilsner-app", async request => {
      const pathname = new URL(request.url).pathname;
      const response = await serve(request);
      if ((pathname === "/" || pathname.startsWith("/settings/")) && app.smokeGate.mode) {
        const mode = app.smokeGate.mode;
        app.smokeGate.mode = null;
        if (mode === "recovery") {
          await new Promise(resolve => { app.smokeGate.recover = resolve; });
          app.smokeGate.recover = null;
          return response;
        }
        const html = (await response.text()).replace(
          /<script\b([^>]*\bsrc="[^"]*\/_expo\/static\/js\/web\/index-[^"]+")[^>]*>/i,
          '<script type="application/x-pilsner-smoke"$1>',
        );
        return new Response(html, { headers: response.headers });
      }
      return response;
    });
  }, join(executable, "../resources/app.asar/renderer.cjs"));
  const arm = mode => application.evaluate(({ app }, value) => { app.smokeGate.mode = value; }, mode);
  const firstWindow = await application.browserWindow(first);
  const firstId = await firstWindow.evaluate(window => window.id);
  const secondPending = application.waitForEvent("window", { timeout: 15000 });
  await arm("new-window");
  const secondId = await application.evaluate(({ BrowserWindow, Menu }, firstId) => {
    Menu.getApplicationMenu().items.find(item => item.label === "File").submenu.items[0].click();
    return BrowserWindow.getAllWindows().find(window => window.id !== firstId)?.id;
  }, firstId);
  assert.ok(secondId);
  const held = () => application.evaluate(async ({ BrowserWindow }, id) => {
    const win = BrowserWindow.fromId(id);
    if (!win?.isVisible() || win.webContents.isLoadingMainFrame()) return false;
    try {
      return await win.webContents.executeJavaScript(
        'Boolean(document.querySelector(\'script[type="application/x-pilsner-smoke"]\'))',
      );
    } catch { return false; }
  }, secondId);
  const release = () => application.evaluate(({ BrowserWindow }, id) =>
    BrowserWindow.fromId(id).webContents.executeJavaScript(`(() => {
      const held = document.querySelector('script[type="application/x-pilsner-smoke"]');
      const script = document.createElement("script");
      script.src = held.src;
      held.replaceWith(script);
    })()`), secondId);
  await waitFor(held, "the new window request is held before renderer startup");
  const focusSecond = () => application.evaluate(({ BrowserWindow }, id) => {
    BrowserWindow.fromId(id).focus();
    return BrowserWindow.getFocusedWindow()?.id;
  }, secondId);
  assert.equal(await focusSecond(), secondId);
  openLink("pilsner://settings/chat");
  openLink("pilsner://settings/appearance");
  assert.equal(pathname(first), "/settings/general");
  await release();
  const second = await secondPending;
  const secondWindow = await application.browserWindow(second);
  await route(second, "/settings/appearance");
  assert.equal(pathname(first), "/settings/general");
  console.log("PASS: the latest queued link waits for the focused second window and cannot change its sibling.");

  await arm("recovery");
  await secondWindow.evaluate(window => window.webContents.forcefullyCrashRenderer());
  await waitFor(() => application.evaluate(({ app }) => Boolean(app.smokeGate.recover)),
    "the same window is reloading after a real renderer loss");
  assert.equal(await focusSecond(), secondId);
  assert.equal(await application.evaluate(({ app }) => {
    let prevented = false;
    app.emit("open-url", { preventDefault() { prevented = true; } },
      "pilsner://settings/notifications");
    return prevented;
  }), true);
  assert.equal(pathname(first), "/settings/general");
  await application.evaluate(({ app }) => { app.smokeGate.recover(); });
  await waitFor(() => secondWindow.evaluate(window =>
    window.webContents.getURL().endsWith("/settings/notifications")),
  "the recovered window consumes the link queued during recovery");
  assert.equal(pathname(first), "/settings/general");
  assert.equal(await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().length), 2);
  console.log("PASS: the OS open-url callback queues a link during recovery for the recovered window only.");

  await application.close();
  application = undefined;
  application = await _electron.launch({
    executablePath: executable,
    args: [`pilsner://h/${serverId}/agent/${agent.id}`],
    env, timeout: 45000,
  });
  const coldAgent = await application.firstWindow();
  await coldAgent.getByRole("textbox", { name: "Message agent..." }).first().waitFor({ timeout: 15000 });
  await coldAgent.getByText("Open this linked agent", { exact: true }).first().waitFor({ timeout: 15000 });
  console.log("PASS: a cold agent link opens its composer as the daemon catalog reconnects.");
} finally {
  if (application) await application.close();
  try { cli("daemon", "stop"); } catch {}
  rmSync(root, { recursive: true, force: true });
}
