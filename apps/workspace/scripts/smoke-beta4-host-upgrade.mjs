// Keep the released web assets and browser profile across an in-place fixture host upgrade.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.equal(process.env.PILSNER_OFFLINE, "1", "Run inside an isolated offline slot");
assert.equal(process.argv.length, 5, "Pass released executable, released web directory, current executable");
const [prior, web, current] = process.argv.slice(2).map((path) => resolve(path));
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
assert.match(execFileSync(prior, ["--version"], { encoding: "utf8" }), /^pilsner 0\.2\.0-beta\.4\s*$/);
assert.notEqual(prior, current);

const root = mkdtempSync(join(tmpdir(), "pilsner-beta4-host-upgrade-"));
const home = join(root, "home");
const workspace = join(root, "Upgrade fixture");
const configFile = join(home, "config.json");
const endpointFile = join(home, "runtime/endpoint.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "3", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
let binary = prior;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: workspace, env, encoding: "utf8", timeout: 20_000,
}));
const draft = "Unsent fixture across host upgrade";
const seed = "Seed before host upgrade";
let browser, active = false;

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(workspace, { mode: 0o700 });
  const fixture = fileURLToPath(new URL("../../../crates/providers/tests/provider_fixture.py", import.meta.url));
  const config = { listen: "127.0.0.1:0",
    providers: { ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(
      (name) => [name, { disabled: true, probe: false }])),
    codex: { command: "/usr/bin/python3", args: [fixture, "codex"], probe: false } },
  };
  const writeConfig = () => writeFileSync(configFile, JSON.stringify(config), { mode: 0o600 });
  writeConfig();
  cli("daemon", "start", "--web", web);
  active = true;
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const initialSchema = cli("daemon", "diagnostics").storage.schemaVersion;
  assert.ok(Number.isInteger(initialSchema));
  const { id: workspaceId } = cli("workspace", "create", workspace);
  const { id: agentId } = cli("run", "--workspace", workspaceId, "--provider", "codex", "--no-wait", seed);
  assert.equal(cli("wait", agentId).status, "idle");

  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 920 }, locale: "en-US", serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
  const status = [];
  const sent = [];
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));
  const frame = (payload) => typeof payload === "string" && payload.startsWith("{") ? JSON.parse(payload) : null;
  page.on("websocket", (ws) => {
    ws.on("framesent", ({ payload }) => {
      const message = frame(payload)?.message;
      if (message) sent.push(message.type);
    });
    ws.on("framereceived", ({ payload }) => {
      const information = frame(payload)?.message?.payload;
      if (information?.status === "server_info") status.push(information);
    });
  });
  const url = `http://${endpoint.listen}/h/${endpoint.serverId}/workspace/${workspaceId}?open=${encodeURIComponent("agent:" + agentId)}`;
  const composer = page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first();
  const messages = page.getByTestId("assistant-message").filter({ visible: true });
  await page.goto(url);
  await page.getByRole("button", { name: /^Upgrade fixture,/ }).click();
  await page.goto(url);
  await expect(messages.getByText(seed, { exact: true })).toBeVisible({ timeout: 20_000 });
  await composer.fill(draft);
  const draftKey = `agent:${endpoint.serverId}:${agentId}`;
  const checkpoint = () => page.evaluate(({ key, expected }) => ["paseo-drafts", "paseo-drafts-recovery"].map((name) => {
    const envelope = JSON.parse(localStorage.getItem(name) ?? "{}");
    const record = envelope.state?.drafts?.[key];
    return envelope.version === 5 && record?.lifecycle === "active" && record.input?.text === expected;
  }), { key: draftKey, expected: draft });
  await expect.poll(checkpoint).toEqual([true, true]);
  assert.equal(status.at(-1)?.version, "0.2.0-beta.4");
  assert.equal(status.at(-1)?.swarmSchedules, undefined);

  // Save the bound port for the next daemon so the browser origin stays unchanged.
  cli("daemon", "stop");
  active = false;
  config.listen = endpoint.listen;
  writeConfig();
  binary = current;
  status.length = sent.length = 0;
  const ticketsBefore = ticketCount();
  cli("daemon", "start", "--web", web);
  active = true;
  const upgraded = snapshot();
  assert.equal(upgraded.listen, endpoint.listen);
  assert.equal(upgraded.serverId, endpoint.serverId);
  const finalSchema = cli("daemon", "diagnostics").storage.schemaVersion;
  assert.ok(finalSchema > initialSchema, "Fixture database must actually migrate");
  await page.goto(url);
  await expect(messages.getByText(seed, { exact: true })).toBeVisible({ timeout: 20_000 });
  await expect(composer).toHaveValue(draft, { timeout: 20_000 });
  await expect.poll(checkpoint).toEqual([true, true]);
  await expect.poll(() => status.at(-1)?.swarmSchedules).toBe(1);
  assert.equal(status.at(-1)?.serverId, endpoint.serverId);
  assert.ok(ticketCount() > ticketsBefore);

  // Beta.4 still opens the Swarm panel, but cannot create newer Swarm schedules.
  await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
  await page.getByTestId("workspace-header-swarms").click();
  const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
  await expect(panel).toBeVisible();
  await expect(panel.getByRole("button", { name: "Schedule Swarm", exact: true })).toHaveCount(0);
  assert.ok(sent.includes("workspace.swarm.list.request"));
  await panel.getByRole("button", { name: "Close swarm panel", exact: true }).click();
  await expect(composer).toHaveValue(draft);
  await page.getByRole("button", { name: "Send message", exact: true }).click();
  await expect(messages.getByText(draft, { exact: true })).toBeVisible({ timeout: 20_000 });
  assert.equal(cli("wait", agentId).status, "idle");
  assert.ok(!sent.some((type) => /^(schedule\/create|workspace\.swarm\.(destinations|agents|hub-target)\.request)$/.test(type)));
  assert.deepEqual(pageErrors, []);
  console.log(`PASS schema ${initialSchema} -> ${finalSchema}; released browser keeps draft, reopens history, lists Swarms and resumes the fixture agent without newer actions`);
} finally {
  await browser?.close();
  if (active) cli("daemon", "stop");
  rmSync(root, { recursive: true, force: true });
}
