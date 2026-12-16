// Exercise desktop startup with a real Rust host and an isolated synthetic provider.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const { _electron } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const desktop = process.env.PILSNER_DESKTOP_SOURCE ?? fileURLToPath(new URL("../../desktop/", import.meta.url));
const packaged = process.env.PILSNER_TEST_DESKTOP;
assert.ok(process.argv[2], "Pass the Rust CLI executable for this build");
const cliPath = resolve(process.argv[2]);
const profile = mkdtempSync(join(tmpdir(), "pilsner-desktop-host-"));
const home = join(profile, "host");
const project = join(profile, "Orchard");
const endpoint = join(home, "runtime/endpoint.json");
const cli = (...args) => JSON.parse(execFileSync(cliPath, ["--home", home, "--json", ...args], {
  timeout: 20000, encoding: "utf8", env: environment,
}));
const environment = {
  ...process.env,
  XDG_CONFIG_HOME: join(profile, "config"),
  XDG_CACHE_HOME: join(profile, "cache"),
  XDG_DATA_HOME: join(profile, "data"),
  PILSNER_HOME: home,
  PILSNER_DESKTOP_LOCAL: "1",
};
delete environment.PILSNER_DESKTOP_RENDERER;
delete environment.PILSNER_DESKTOP_CLI;
if (!packaged) environment.PILSNER_DESKTOP_CLI = cliPath;
let application;
let page;
async function closeApp() {
  if (!application) return;
  const running = application;
  application = undefined;
  let timer;
  try {
    await Promise.race([
      running.close(),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("Electron did not close its streams")), 15000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}
async function launch({ env = environment, clientOnly = false, args = [] } = {}) {
  application = await _electron.launch({
    executablePath: packaged ?? process.env.PILSNER_ELECTRON_PATH,
    args: packaged ? args : [desktop, ...args],
    env,
    timeout: 45000,
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  await page.locator("#root").waitFor({ state: "visible" });
  assert.equal(new URL(page.url()).protocol, "pilsner-app:");
  if (clientOnly) {
    assert.equal(await page.evaluate(() => "pilsnerLocalHost" in window), false);
    return;
  }
  const identity = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(identity.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  assert.match(identity.serverId, /^srv_[a-f0-9]{32}$/);
  assert.ok(identity.pid > 0);
  const exposed = await page.evaluate(async () => ({
    hint: window.__PASEO_INITIAL_DAEMON_CONNECTION__,
    refused: await window.pilsnerLocalHost?.ticket("127.0.0.1:0") === null,
    node: Boolean(window.process?.versions?.node),
  }));
  assert.deepEqual(exposed, { hint: { listen: identity.listen }, refused: true, node: false });
  return identity;
}
async function visible(name) {
  await page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: name, visible: true }).first().waitFor();
}
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(project);
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fileURLToPath(new URL("./browser-provider-fixture.py", import.meta.url)), profile],
        probe: false, models: [{ id: "fixture", label: "Synthetic model", isDefault: true }],
        defaultModel: "fixture",
      },
    },
  }), { mode: 0o600 });
  const first = await launch();
  const workspace = cli("workspace", "create", project, "--name", "Citrus");
  await visible("Citrus");
  await page.reload();
  await visible("Citrus");
  const afterReload = join(profile, "AfterReload");
  mkdirSync(afterReload);
  cli("workspace", "create", afterReload, "--name", "Pomelo");
  await visible("Pomelo");
  const agent = cli("rpc", "agent.create", JSON.stringify({
    workspaceId: workspace.id, provider: "codex", title: "Preserve this draft",
  }));
  const draft = "Unsent note for the citrus agent";
  await page.goto(new URL(`/h/${first.serverId}/agent/${agent.id}`, page.url()).href);
  const composer = () => page.getByRole("textbox", { name: "Message agent..." }).first();
  await composer().fill(draft);
  await page.waitForFunction(text => Object.keys(localStorage).some(key =>
    key.includes("drafts") && localStorage.getItem(key)?.includes(text)), draft);
  await page.evaluate(() => localStorage.setItem("fixture-layout", "two panes"));
  await closeApp();
  const second = await launch({ args: ["--open-server=" + first.serverId, "--open-agent=" + agent.id] });
  assert.deepEqual(second, first);
  await visible("Citrus");
  assert.equal(await page.evaluate(() => localStorage.getItem("fixture-layout")), "two panes");
  await composer().waitFor();
  await page.waitForFunction(text => Array.from(document.querySelectorAll("textarea,input"))
    .some(input => input.value === text), draft);
  assert.equal(await composer().inputValue(), draft);
  assert.equal(cli("logs", agent.id).filter(row => row.kind === "user_message").length, 0);
  if (packaged) {
    const pendingWindow = application.waitForEvent("window", { timeout: 20000 });
    const result = cli("agent", "open", agent.id.slice(0, 15));
    assert.deepEqual(result, { agentId: agent.id, serverId: first.serverId, status: "opened" });
    const opened = await pendingWindow;
    await opened.waitForFunction(text => Array.from(document.querySelectorAll("textarea,input"))
      .some(input => input.value === text), draft);
    assert.equal(await opened.getByRole("textbox", { name: "Message agent..." }).first().inputValue(), draft);
    assert.equal(application.windows().length, 2);
    assert.deepEqual(JSON.parse(readFileSync(endpoint, "utf8")), first);
    await opened.close();
    console.log("PASS: packaged CLI resolved an agent prefix and opened it in the running desktop.");
  }
  const next = join(profile, "Grove");
  mkdirSync(next);
  const lemon = cli("workspace", "create", next, "--name", "Lemon");
  await visible("Lemon");
  if (packaged) {
    for (const command of ["workspace", "project"]) {
      const pending = application.waitForEvent("window", { timeout: 20000 });
      const result = cli(command, "open", next);
      assert.equal(result.workspaceId, lemon.id);
      const opened = await pending;
      await opened.waitForURL(url => url.pathname === `/h/${first.serverId}/workspace/${lemon.id}`);
      await opened.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().waitFor();
      await opened.close();
    }
    assert.deepEqual(JSON.parse(readFileSync(endpoint, "utf8")), first);
    console.log("PASS: packaged workspace and project commands select the requested checkout.");
  }
  cli("daemon", "restart", "--listen", "127.0.0.1:0");
  const restarted = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.equal(restarted.serverId, first.serverId);
  assert.notEqual(restarted.pid, first.pid);
  const later = join(profile, "AfterRestart");
  mkdirSync(later);
  cli("workspace", "create", later, "--name", "Mandarin");
  await page.waitForFunction(target => window.pilsnerLocalHost.current() === target,
    restarted.listen, { timeout: 30000 });
  await visible("Mandarin");
  assert.equal(await composer().inputValue(), draft);
  await page.reload();
  await visible("Mandarin");
  assert.equal(await page.evaluate(() => window.__PASEO_INITIAL_DAEMON_CONNECTION__.listen), restarted.listen);
  console.log("PASS: a live window followed the verified host restart and retained its unsent draft.");
  await closeApp();
  const other = join(profile, "other");
  await launch({ env: { ...environment, PILSNER_HOME: other, PILSNER_DESKTOP_LOCAL: "0" }, clientOnly: true });
  assert.equal(await page.evaluate(() => localStorage.getItem("fixture-layout")), null);
  assert.equal(existsSync(join(other, "runtime/endpoint.json")), false);
  await closeApp();
  console.log("PASS: automatic login, live workspace sync, reload, same-daemon reattachment, target refusal, persistent and separate profiles.");
} catch (error) {
  if (page && !page.isClosed()) {
    console.error((await page.locator("body").innerText()).slice(0, 600));
  }
  throw error;
} finally {
  try {
    await closeApp();
  } finally {
    if (existsSync(endpoint)) cli("daemon", "stop");
    rmSync(profile, { recursive: true, force: true });
  }
}
