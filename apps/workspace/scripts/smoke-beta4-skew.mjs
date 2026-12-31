// Keep the same released host and browser profile while replacing only web assets.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.equal(process.env.PILSNER_OFFLINE, "1", "Run inside an isolated offline slot");
assert.equal(process.argv.length, 5, "Pass beta.4 executable, beta.4 web directory and current web directory");
const [binary, priorWeb, currentWeb] = process.argv.slice(2).map((path) => resolve(path));
const require = createRequire(import.meta.url);
const { chromium, expect } = require("@playwright/test");
const { WebSocket } = require("ws");
assert.match(execFileSync(binary, ["--version"], { encoding: "utf8" }), /^pilsner 0\.2\.0-beta\.4\s*$/);

const root = mkdtempSync(join(tmpdir(), "pilsner-beta4-skew-"));
const home = join(root, "home");
const workspace = join(root, "Compatibility fixture");
const served = join(root, "served");
const runtime = join(home, "runtime");
const snapshot = () => JSON.parse(readFileSync(join(runtime, "endpoint.json"), "utf8"));
const environment = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "3", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: workspace, env: environment, encoding: "utf8", timeout: 20_000,
}));
const draft = "Unsent compatibility fixture";
const graphTitle = "Saved beta.4 Swarm";
let browser, active = false;

async function seedSwarm(endpoint, workspaceId) {
  const socket = new WebSocket("ws://" + endpoint.listen + "/ws");
  try {
    const requestId = randomUUID();
    let serverInfo;
    await new Promise((done, fail) => {
      const timeout = setTimeout(() => fail(new Error("Timed out seeding the released host")), 12_000);
      socket.once("error", fail);
      socket.once("open", () => socket.send(JSON.stringify({
        type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "cli",
        auth: { kind: "localCredential", token: readFileSync(join(runtime, "local-credential"), "utf8").trim() },
      })));
      socket.on("message", (raw, binary) => {
        if (binary) return;
        try {
          const { type, payload } = JSON.parse(raw.toString()).message ?? {};
          if (type === "status" && payload.status === "server_info") {
            serverInfo = payload;
            socket.send(JSON.stringify({ type: "session", message: {
              type: "workspace.swarm.create.request", requestId, definition: {
                id: "swarm_" + randomUUID(), workspaceId, ownerId: "ignored", title: graphTitle,
                createdAt: "fixture", updatedAt: "fixture", autoApproveThrough: 0, evaluatorRequired: false,
                nodes: [{ id: "review", title: "Review a fixture", kind: "analysis", topology: "local",
                  riskClass: "r0", dependsOn: [], maxAttempts: 1, requiredArtifacts: [] }],
              },
            } }));
          } else if (payload?.requestId === requestId) {
            clearTimeout(timeout);
            assert.equal(type, "workspace.swarm.create.response");
            assert.equal(payload.swarm?.title, graphTitle);
            done();
          }
        } catch (error) {
          clearTimeout(timeout);
          fail(error);
        }
      });
    });
    assert.equal(serverInfo.version, "0.2.0-beta.4");
    assert.equal(serverInfo.swarmSchedules, undefined);
    assert.equal(serverInfo.pairedSwarmAgents, undefined);
  } finally {
    socket.terminate();
  }
}

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(workspace, { mode: 0o700 });
  cpSync(priorWeb, served, { recursive: true });
  const fixture = fileURLToPath(new URL("../../../crates/providers/tests/provider_fixture.py", import.meta.url));
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0",
    providers: { ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(
      (name) => [name, { disabled: true, probe: false }])),
    codex: { command: "/usr/bin/python3", args: [fixture, "codex"], probe: false } },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", served);
  active = true;
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const { id: workspaceId } = cli("workspace", "create", workspace);
  const { id: agentId } = cli("run", "--workspace", workspaceId, "--provider", "codex", "--no-wait", "Seed only");
  assert.equal(cli("wait", agentId).status, "idle");
  await seedSwarm(endpoint, workspaceId);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 920 }, locale: "en-US", serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
  const requests = [];
  const statuses = [];
  const errors = [];
  const socketAttempts = [];
  let swapped = false;
  await page.routeWebSocket("**", (route) => {
    const target = new URL(route.url());
    socketAttempts.push([target.protocol, target.hostname, target.port, target.pathname]);
    if (target.protocol === "ws:" && target.hostname === "127.0.0.1" &&
        target.port === endpoint.listen.split(":").at(-1) && target.pathname === "/ws") {
      if (!swapped) {
        route.connectToServer();
        return;
      }
      // The current export is separate from the released host's web entry point.
      // Give only its disposable browser connection local-owner identity.
      const daemon = new WebSocket("ws://" + endpoint.listen + "/ws");
      route.onClose(() => daemon.terminate());
      daemon.on("error", () => route.close());
      daemon.on("close", () => route.close());
      daemon.on("message", (data, binary) => route.send(binary ? data : data.toString()));
      route.onMessage((message) => {
        let data = message;
        if (typeof message === "string") {
          const frame = JSON.parse(message);
          requests.push(frame.message?.type ?? frame.type);
          if (frame.type === "hello") {
            const token = readFileSync(join(runtime, "local-credential"), "utf8").trim();
            data = JSON.stringify({ ...frame, auth: { kind: "localCredential", token } });
          }
        }
        if (daemon.readyState === WebSocket.OPEN) daemon.send(data);
        else if (daemon.readyState === WebSocket.CONNECTING) daemon.once("open", () => daemon.send(data));
      });
    } else route.close();
  });
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, record] of [["framesent", requests], ["framereceived", statuses]]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const frame = JSON.parse(payload);
          record.push(frame.message?.payload?.status ?? frame.message?.type ?? frame.type);
        }
      });
    }
  });
  const url = `http://${endpoint.listen}/h/${endpoint.serverId}/workspace/${workspaceId}?open=${encodeURIComponent("agent:" + agentId)}`;
  const composer = page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first();
  await page.goto(url);
  // The released browser can redirect its initial deep link to onboarding.
  await page.getByRole("button", { name: /^Compatibility fixture,/ }).click();
  await page.goto(url);
  await expect(page.getByTestId("assistant-message").filter({ visible: true }).first()).toBeVisible({ timeout: 20_000 });
  await composer.fill(draft);
  await expect(composer).toHaveValue(draft);
  // The composer debounces storage; do not replace assets until the old browser committed the draft.
  await expect.poll(() => page.evaluate((value) => Object.values(localStorage).some((x) => x.includes(value)), draft)).toBe(true);
  const draftCheckpoint = () => page.evaluate(({ key, value }) => ["paseo-drafts", "paseo-drafts-recovery"].map((name) => {
    const envelope = JSON.parse(localStorage.getItem(name) ?? "{}");
    const record = envelope.state?.drafts?.[key];
    return envelope.version === 5 && record?.lifecycle === "active" && record.input?.text === value;
  }), { key: "agent:" + endpoint.serverId + ":" + agentId, value: draft });
  await expect.poll(draftCheckpoint).toEqual([true, true]);
  renameSync(served, join(root, "prior-web"));
  cpSync(currentWeb, served, { recursive: true });
  // The daemon freezes index.html at startup. Supply the new index for the
  // document only; the released daemon still serves assets and every API call.
  await page.route(url, async (route) => {
    assert.ok(route.request().isNavigationRequest());
    await route.fulfill({ path: join(served, "index.html"), contentType: "text/html" });
  });
  requests.length = statuses.length = errors.length = socketAttempts.length = 0;
  swapped = true;
  // Reopen the same conversation explicitly; some clients consume the open query
  // during startup, so a reload of the resulting URL can just show the workspace.
  await page.goto(url);
  try {
    await expect(composer).toHaveValue(draft, { timeout: 20_000 });
  } catch (error) {
    console.error("Synthetic fixture after web replacement:", (await page.locator("body").innerText()).slice(0, 450),
      { requests: [...new Set(requests)], statuses: [...new Set(statuses)], tickets: ticketCount(), socketAttempts, errors });
    throw error;
  }
  await expect.poll(draftCheckpoint).toEqual([true, true]);
  await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
  await page.getByTestId("workspace-header-swarms").click();
  const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
  await expect(panel.getByText(graphTitle, { exact: true }).first()).toBeVisible();
  await expect(panel.getByText(/Swarm scheduling is unavailable on this connection/)).toBeVisible();
  for (const name of ["Schedule Swarm", "Add paired agent node", "Add paired measurement node", "Review paired Hub transfer"]) {
    await expect(panel.getByRole("button", { name, exact: true })).toHaveCount(0);
  }
  assert.ok(requests.includes("workspace.swarm.list.request"));
  assert.ok(!requests.some((type) => /^(schedule\/create|workspace\.swarm\.(agents|destinations|measurements|hub-target)\.request)$/.test(type)));
  assert.ok(ticketCount() > 0);
  console.log("PASS both version-5 beta.4 draft checkpoints survive a current browser load; released host still lists the Swarm without unsupported controls or requests");
} finally {
  await browser?.close();
  if (active) cli("daemon", "stop");
  rmSync(root, { recursive: true, force: true });
}
