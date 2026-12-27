// Exercise scoped browser recovery against two real hosts and a restarted Rust relay.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
assert.ok(process.argv[2], "Pass the built pilsner with a sibling pilsner-relay");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app");
const root = mkdtempSync(join(tmpdir(), "pilsner-relay-deployment-"));
const peer = join(root, "peer");
const viewer = join(root, "viewer");
const checkout = join(root, "project");
const env = { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const options = { cwd: root, encoding: "utf8", env, timeout: 45_000 };
const endpointFile = (home) => join(home, "runtime/endpoint.json");
const snapshot = (home) => JSON.parse(readFileSync(endpointFile(home), "utf8"));
const command = (home, ...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], options));
const owner = (...args) => command(peer, ...args);
const local = (...args) => command(viewer, ...args);
const providers = Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
  .map((id) => [id, { disabled: true, probe: false }]));
const title = "Relay deployment stream";
const prompt = "Synthetic conversation for the private relay deployment.";
let relay;
let browser;
let address = "127.0.0.1:0";
const daemons = new Map();

async function startDaemon(home, ...args) {
  let output = "";
  const child = spawn(binary, ["--home", home, "daemon", "run", ...args], {
    cwd: root, env, stdio: ["ignore", "pipe", "pipe"],
  });
  daemons.set(home, child);
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", chunk => { output = (output + chunk).slice(-4096); });
  }
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline && child.exitCode === null && child.signalCode === null) {
    if (existsSync(endpointFile(home)) && snapshot(home).pid === child.pid) return;
    await delay(50);
  }
  throw new Error(`Fixture daemon did not start: ${output}`);
}

async function startRelay() {
  relay = spawn(join(dirname(binary), "pilsner-relay"), ["--listen", address], {
    cwd: root, env, stdio: ["ignore", "ignore", "pipe"],
  });
  const lines = createInterface({ input: relay.stderr });
  const line = await once(lines, "line", { signal: AbortSignal.timeout(10_000) })
    .then(([value]) => value).finally(() => lines.close());
  const bound = line.match(/^pilsner-relay listening on (127\.0\.0\.1:[1-9]\d*)$/)?.[1];
  assert.ok(bound, "The disposable relay did not bind loopback: " + line);
  assert.ok(address.endsWith(":0") || address === bound, "Relay restarted on a different endpoint");
  address = bound;
  const ready = await fetch("http://" + address + "/readyz", { signal: AbortSignal.timeout(5_000) });
  assert.ok(ready.ok);
}

async function stopRelay() {
  const child = relay;
  relay = null;
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const exited = once(child, "exit", { signal: AbortSignal.timeout(10_000) });
  // Replace the relay process with its lanes still open, simulating a hard deployment outage.
  child.kill("SIGTERM");
  await exited;
}

try {
  await startRelay();
  for (const dir of [peer, viewer, checkout]) mkdirSync(dir, { mode: 0o700 });
  writeFileSync(join(peer, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0", relayEnabled: true, relayUrl: "ws://" + address,
    providers: { ...providers, mock: {
      adapter: "mock", probe: false,
      env: {
        PILSNER_MOCK_STREAM_CHUNKS: "100",
        PILSNER_MOCK_STREAM_INTERVAL_MS: "1000",
        PILSNER_MOCK_ASSISTANT_RESPONSE: Array.from({ length: 100 }, (_, i) =>
          `Synthetic segment ${i + 1}. `).join(""),
      },
    } },
  }), { mode: 0o600 });
  writeFileSync(join(viewer, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0", relayEnabled: false, providers,
  }), { mode: 0o600 });
  await startDaemon(peer);
  await startDaemon(viewer, "--web", web);
  const endpoint = snapshot(viewer);
  const remoteId = snapshot(peer).serverId;
  const workspace = owner("workspace", "create", checkout).id;
  const agent = owner("rpc", "agent.create", JSON.stringify({
    workspaceId: workspace, provider: "mock", model: "five-minute-stream", title, prompt,
  }));
  const invitation = owner("daemon", "pair", "--scope", "observe").invitation;
  const ownerStatus = () => owner("rpc", "agent.get", JSON.stringify({ id: agent.id }));
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const { page } = await desktopOwner(context, endpoint, () => snapshot(viewer), local);
  const directSockets = new Set();
  let routeOpens = 0;
  let registrationId;
  page.on("websocket", socket => {
    directSockets.add(socket.url());
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      if (JSON.parse(payload).message?.type === "hosts.route.open.request") routeOpens++;
    });
    socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "hosts.list.response" || message?.type === "hosts.changed") {
        registrationId ??= message.payload.directory.hosts
          .find(({ serverId }) => serverId === remoteId)?.registrationId;
      }
    });
  });
  await page.goto(`http://${endpoint.listen}/settings/hosts/${endpoint.serverId}/devices`);
  const button = (name) => page.getByRole("button", { name, exact: true });
  await page.getByText("Skip setup", { exact: true }).click();
  await button("Add paired host").click();
  await page.getByLabel("Invitation", { exact: true }).fill(invitation);
  await button("Review invitation").click();
  await expect(page.getByText("Server ID: " + remoteId, { exact: true })).toBeVisible();
  assert.deepEqual(local("host", "list"), []);
  assert.deepEqual(owner("host", "devices"), []);
  await page.getByRole("textbox", { name: "Device name", exact: true }).fill("Relay restart viewer");
  await page.getByRole("textbox", { name: "Local label (optional)", exact: true }).fill("Self-hosted relay");
  await button("Confirm pairing").click();
  const card = page.getByTestId("devices-connected-hosts-card");
  await expect.poll(() => registrationId, { timeout: 25_000 }).toMatch(/^reg_/);
  const rowId = "devices-outbound-host-" + registrationId;
  const row = card.getByTestId(rowId);
  await expect(row).toContainText("Self-hosted relay", { timeout: 25_000 });
  const grant = local("host", "inspect", remoteId);
  assert.equal(grant.scope, "observe");
  assert.ok(grant.device_id);
  assert.equal(routeOpens, 0);
  await row.getByTestId(rowId + "-toggle").click();

  const reader = page.getByTestId("devices-paired-agent-reader");
  const transcript = page.getByTestId("devices-paired-agent-transcript");
  const reconnecting = reader.getByText(/^Reconnecting/);
  const visibleTitle = reader.getByRole("button", { name: title, exact: true });
  async function openTranscript() {
    await row.getByRole("button", { name: "View agents", exact: true }).click();
    await expect(visibleTitle).toBeVisible({ timeout: 25_000 });
    await visibleTitle.click();
    await expect(transcript.getByText(prompt, { exact: true })).toBeVisible({ timeout: 25_000 });
    await expect(reader.getByTestId("devices-paired-agent-queue")).toHaveCount(0);
  }
  await openTranscript();
  await expect(transcript.getByText("Assistant", { exact: true })).toBeVisible();
  const before = await transcript.innerText();
  const logs = () => owner("rpc", "agent.logs", JSON.stringify({ id: agent.id }));
  const prior = logs();
  const originalTurn = prior.find(({ kind }) => kind === "turn_started").data.turnId;
  const continued = ({ kind, data, seq }) =>
    kind === "text_delta" && data.turnId === originalTurn && seq > prior.at(-1).seq;
  assert.equal(ownerStatus().status, "running");
  const stoppedAt = performance.now();
  await stopRelay();
  await expect(reconnecting).toBeVisible({ timeout: 25_000 });
  const disconnectedAt = performance.now();
  const disconnectedText = await transcript.innerText();
  await expect(visibleTitle).toBeDisabled();
  assert.equal(ownerStatus().status, "running");
  await expect.poll(() => logs().some(continued), { timeout: 15_000 }).toBe(true);
  assert.equal(await transcript.innerText(), disconnectedText);
  await startRelay();
  const readyAt = performance.now();
  await expect(reconnecting).toHaveCount(0, { timeout: 25_000 });
  await expect.poll(async () => transcript.innerText(), { timeout: 15_000 }).not.toBe(disconnectedText);
  await expect(transcript.getByText(prompt, { exact: true })).toHaveCount(1);
  await expect(transcript.getByText("Assistant", { exact: true })).toHaveCount(1);
  assert.notEqual(await transcript.innerText(), before);
  const resumed = logs();
  assert.deepEqual(resumed.filter(({ kind }) => kind === "turn_started").map(({ data }) => data.turnId),
    [originalTurn]);
  assert.ok(resumed.some(continued));
  assert.equal(ownerStatus().status, "running");
  assert.ok(routeOpens >= 2, "Recovery did not authorize a fresh route");
  assert.equal(local("host", "inspect", remoteId).device_id, grant.device_id);
  const recoveredAt = performance.now();

  const beforeRevocation = routeOpens;
  assert.equal(owner("host", "revoke", grant.device_id).revoked, true);
  await expect(transcript).toHaveCount(0, { timeout: 25_000 });
  await expect(visibleTitle).toHaveCount(0);
  await expect(reconnecting).toHaveCount(0);
  await delay(1_000);
  assert.equal(routeOpens, beforeRevocation, "A revoked grant must not be retried");
  await row.getByRole("button", { name: "View agents", exact: true }).click();
  await expect(reader.getByText(/unavailable|could not|unable/i)).toBeVisible({ timeout: 25_000 });
  await expect(transcript).toHaveCount(0);
  assert.deepEqual([...directSockets], ["ws://" + endpoint.listen + "/ws"]);
  console.log("PASS: paired browser read, automatic recovery across relay replacement, uninterrupted turn and revocation",
    JSON.stringify({ indicationMs: Math.round(disconnectedAt - stoppedAt), recoverMs: Math.round(recoveredAt - readyAt) }));
} finally {
  await browser?.close();
  try {
    for (const [home, child] of [...daemons].reverse()) {
      if (child.exitCode !== null || child.signalCode !== null) continue;
      const exited = once(child, "exit", { signal: AbortSignal.timeout(65_000) });
      if (existsSync(endpointFile(home))) {
        try {
          command(home, "daemon", "stop");
        } finally {
          if (existsSync(endpointFile(home))) child.kill("SIGTERM");
        }
      } else {
        child.kill("SIGTERM");
      }
      await exited;
    }
  } finally {
    await stopRelay();
    rmSync(root, { recursive: true, force: true });
  }
}
