// Exercise desktop startup with a real Rust host and a disposable, provider-free home.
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
  timeout: 20000, encoding: "utf8",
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
async function launch() {
  application = await _electron.launch({
    executablePath: packaged ?? process.env.PILSNER_ELECTRON_PATH,
    args: packaged ? [] : [desktop],
    env: environment,
    timeout: 45000,
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  await page.locator("#root").waitFor({ state: "visible" });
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
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  const first = await launch();
  cli("workspace", "create", project, "--name", "Citrus");
  await visible("Citrus");
  await page.reload();
  await visible("Citrus");
  const afterReload = join(profile, "AfterReload");
  mkdirSync(afterReload);
  cli("workspace", "create", afterReload, "--name", "Pomelo");
  await visible("Pomelo");
  await closeApp();
  const second = await launch();
  assert.deepEqual(second, first);
  await visible("Citrus");
  const next = join(profile, "Grove");
  mkdirSync(next);
  cli("workspace", "create", next, "--name", "Lemon");
  await visible("Lemon");
  await closeApp();
  console.log("PASS: automatic desktop authentication, live workspace sync, reload, same-daemon reattachment and foreign-target refusal.");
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
