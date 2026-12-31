// Follow real pending permissions from Needs you into their owning workspace.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const provider = fileURLToPath(new URL("../../../tests/sdk_acp_policy_journey.py", import.meta.url));
assert.ok(existsSync(join(web, "index.html")));
const root = mkdtempSync(join(tmpdir(), "pilsner-needs-you-"));
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const password = randomUUID();
const providerName = "fixture-acp";
const agentTitle = "Shared approval title";
const empty = "Nothing needs your response.";
const restricted = "Pending requests are unavailable on this connection.";
const choices = { deny: { outcome: "selected", optionId: "never" },
  allow: { outcome: "selected", optionId: "yes-once" } };
const hosts = [];
let browser;

function host(name) {
  const home = join(root, name);
  const endpointFile = join(home, "runtime/endpoint.json");
  const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    cwd: root, env, encoding: "utf8", timeout: 45000,
  }));
  const rpc = (method, input) => cli("rpc", method, JSON.stringify(input));
  const results = join(home, "decisions.jsonl");
  const outcomes = () => existsSync(results) ?
    readFileSync(results, "utf8").trim().split("\n").filter(Boolean).map(line => JSON.parse(line).outcome) : [];
  const fixture = { snapshot, cli, rpc, outcomes, endpointFile };
  hosts.push(fixture);
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"].map(
        name => [name, { disabled: true, probe: false }])),
      [providerName]: { adapter: "acp", command: "/usr/bin/python3", probe: false,
        args: ["-I", "-B", provider, "--provider", results],
        models: [{ id: "fixture-model", label: "Fixture", isDefault: true }], defaultModel: "fixture-model" },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  return Object.assign(fixture, { endpoint, base: "http://" + endpoint.listen });
}

function agent(host, name) {
  const checkout = join(root, name);
  mkdirSync(checkout, { mode: 0o700 });
  const { id: workspaceId } = host.cli("workspace", "create", checkout, "--name", name);
  const { id } = host.rpc("agent.create", { workspaceId, provider: providerName, title: agentTitle });
  return { id, workspaceId };
}

async function approveLater(host, agent) {
  host.rpc("agent.send", { id: agent.id, prompt: "ask native" });
  await expect.poll(() => host.cli("permit", "ls").length, { timeout: 15000 }).toBe(1);
}

const group = (page, host) => page.getByTestId("needs-you-group-" + host.endpoint.serverId);
const rows = (page, host) => group(page, host).getByRole("button", { name: new RegExp("^Open " + agentTitle) });

async function openNeedsYou(page) {
  await page.getByTestId("sidebar-needs-you").filter({ visible: true }).click({ timeout: 20000 });
  await expect(page.getByTestId("needs-you")).toBeVisible();
}

async function prepareOwner(host, restrictedPeer) {
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, host.endpoint, host.snapshot, host.cli);
  if (restrictedPeer) {
    const port = restrictedPeer.endpoint.listen.split(":")[1];
    await context.routeWebSocket(new RegExp("^ws://(?:127[.]0[.]0[.]1|localhost):" + port + "/ws$"),
      socket => socket.connectToServer());
  }
  const sent = [];
  const errors = [];
  const sockets = [];
  owner.page.on("pageerror", error => errors.push(error.name));
  owner.page.on("websocket", socket => {
    sockets.push(socket);
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "agent_permission_response") {
        sent.push({ url: socket.url(), agentId: message.agentId, requestId: message.requestId });
      }
    });
  });
  return { ...owner, sent, errors, sockets };
}

async function routeAndRespond(owner, host, target, action) {
  const { page } = owner;
  const row = rows(page, host);
  await expect(row).toHaveCount(1, { timeout: 15000 });
  const sentBefore = owner.sent.length;
  const [request] = host.cli("permit", "ls");
  assert.ok(request?.id);
  await row.focus();
  await row.press("Enter");
  await expect.poll(() => new URL(page.url()).pathname).toBe(
    "/h/" + host.endpoint.serverId + "/workspace/" + target.workspaceId,
  );
  assert.equal(new URL(page.url()).origin, host.base);
  const button = page.getByRole("button", { name: action, exact: true });
  await expect(button).toBeVisible({ timeout: 15000 });
  assert.equal(owner.sent.length, sentBefore, "Opening the approval must not submit an answer");
  await button.click();
  await expect.poll(() => owner.sent.length).toBe(sentBefore + 1);
  assert.deepEqual(owner.sent.at(-1), { url: "ws://" + host.endpoint.listen + "/ws",
    agentId: target.id, requestId: request.id });
  await expect.poll(() => host.cli("permit", "ls")).toEqual([]);
  await expect.poll(() => host.rpc("agent.get", { id: target.id }).status).toBe("idle");
}

try {
  const local = host("local");
  const remote = host("peer");
  const first = agent(local, "First local workspace");
  const second = agent(local, "Second local workspace");
  const peer = agent(remote, "Remote workspace");
  await approveLater(local, second);
  await approveLater(remote, peer);

  browser = await chromium.launch({ channel: "chrome", headless: true });
  const owner = await prepareOwner(local, remote);
  const peerOwner = await prepareOwner(remote);
  const { page } = owner;
  const peerDevices = remote.base + "/settings/hosts/" + remote.endpoint.serverId + "/devices";
  await peerOwner.page.goto(peerDevices);
  const passwordRow = peerOwner.page.getByTestId("devices-password-row").filter({ visible: true }).first();
  await expect(passwordRow).toContainText("Password access is off", { timeout: 20000 });
  await passwordRow.click();
  await peerOwner.page.getByTestId("daemon-password-new-input").fill(password);
  await peerOwner.page.getByTestId("daemon-password-confirm-input").fill(password);
  await peerOwner.page.getByTestId("daemon-password-submit-button").click();
  await expect(passwordRow).toContainText("Required for remote connections", { timeout: 15000 });

  await page.goto(local.base + "/settings");
  await page.getByTestId("settings-host-picker").filter({ visible: true }).click();
  await page.getByTestId("settings-add-host").filter({ visible: true }).click();
  await page.getByTestId("add-host-method-direct").click();
  await page.getByTestId("direct-host-input").fill("127.0.0.1");
  await page.getByTestId("direct-port-input").fill(remote.endpoint.listen.split(":")[1]);
  await page.getByTestId("direct-password-input").fill(password);
  await page.getByTestId("direct-host-submit").click();
  await expect(page.getByTestId("add-host-modal")).toHaveCount(0, { timeout: 15000 });

  // This reload restores a directory cursor from a page that already saw the approval.
  await page.goto(local.base);
  await openNeedsYou(page);
  await expect(group(page, remote)).toContainText(restricted, { timeout: 15000 });
  await expect(rows(page, remote)).toHaveCount(0);
  await expect(group(page, local)).toContainText("Tool approvals (1)", { timeout: 15000 });
  await page.getByTestId("needs-you-host-filter").click();
  await page.getByTestId("needs-you-host-" + remote.endpoint.serverId).click();
  await expect(group(page, local)).toHaveCount(0);
  await expect(group(page, remote)).toContainText(restricted);
  await expect(rows(page, remote)).toHaveCount(0);
  assert.deepEqual(owner.sent, []);
  await page.getByTestId("needs-you-host-filter").click();
  await page.getByTestId("needs-you-host-" + local.endpoint.serverId).click();
  await expect(group(page, remote)).toHaveCount(0);
  assert.deepEqual(local.outcomes(), []);
  assert.deepEqual(remote.outcomes(), []);
  await routeAndRespond(owner, local, second, "Deny");
  assert.deepEqual(local.outcomes(), [choices.deny]);
  assert.deepEqual(remote.outcomes(), []);
  assert.equal(remote.cli("permit", "ls").length, 1);
  assert.equal(local.rpc("agent.get", { id: first.id }).status, "idle");
  await openNeedsYou(page);
  await expect(group(page, local)).toContainText(empty);
  await approveLater(local, first);
  await routeAndRespond(owner, local, first, "Allow once");
  assert.deepEqual(local.outcomes(), [choices.deny, choices.allow]);
  await openNeedsYou(page);
  await expect(group(page, local)).toContainText(empty);

  await expect(group(page, remote)).toContainText(restricted);
  const port = remote.endpoint.listen.split(":")[1];
  const remoteSocket = owner.sockets.findLast(socket => !socket.isClosed() && new URL(socket.url()).port === port);
  assert.ok(remoteSocket, "Expected an authenticated peer socket");
  const revocation = remote.cli("daemon", "set-password", "--remove");
  assert.equal(revocation.appliedLive, true);
  assert.equal(revocation.passwordConfigured, false);
  await expect.poll(() => remoteSocket.isClosed(), { timeout: 15000 }).toBe(true);
  await expect(group(page, remote)).toContainText("Host offline. Pending requests are hidden.", { timeout: 20000 });
  await expect(rows(page, remote)).toHaveCount(0);
  assert.equal(remote.cli("permit", "ls").length, 1);
  assert.deepEqual(remote.outcomes(), []);

  await peerOwner.page.goto(remote.base);
  await openNeedsYou(peerOwner.page);
  await routeAndRespond(peerOwner, remote, peer, "Deny");
  assert.deepEqual(remote.outcomes(), [choices.deny]);
  assert.ok(owner.ticketCount() > 0 && peerOwner.ticketCount() > 0);
  assert.equal(owner.sent.length, 2);
  assert.equal(peerOwner.sent.length, 1);
  assert.deepEqual(owner.errors, []);
  assert.deepEqual(peerOwner.errors, []);
  console.log("PASS: Needs you routed real owner approvals to the exact host, workspace and agent.");
  console.log("PASS: The password peer stayed restricted across host filtering and credential revocation.");
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      for (const host of hosts.reverse()) {
        if (existsSync(host.endpointFile)) host.cli("daemon", "stop");
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
