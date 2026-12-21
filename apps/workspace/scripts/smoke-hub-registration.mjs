// Verify desktop owner Hub status, permission removal, and disconnect against a loopback Hub.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
  : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const root = mkdtempSync(join(tmpdir(), "pilsner-hub-registration-"));
const home = join(root, "host");
const endpointFile = join(home, "runtime/endpoint.json");
const registration = join(home, "hub-worker.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 45000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8" },
}));

const worker = randomUUID();
const bearer = randomBytes(32).toString("hex");
const name = "fixture-worker-" + randomBytes(4).toString("hex");
const workspaceId = "private-workspace-" + randomUUID();
const privateHub = "private-hub-response-" + randomUUID();
const secrets = [bearer, name, workspaceId, privateHub];
const containsSecret = (text, values = secrets) =>
  typeof text === "string" && values.some(value => text.includes(value));
let saved;
let revocation = 204;
let lookups = 0;
let deletes = 0;
const updates = [];
let invalidHubRequest = false;
const hub = createServer(async (req, res) => {
  const path = "/v1/workers/" + worker;
  const mutating = req.method === "PUT";
  const reply = () => {
    const { id, workspaces, grantRevision } = saved;
    res.writeHead(200, { "Content-Type": "application/json" })
      .end(JSON.stringify({ id, name, workspaces, grantRevision, lastSeenMs: null, internal: privateHub }));
  };
  if (req.headers.authorization !== "Bearer " + bearer ||
      (mutating ? req.url !== path + "/permissions" :
        req.url !== path || !["GET", "DELETE"].includes(req.method))) {
    invalidHubRequest = true;
    res.writeHead(404).end();
    return;
  }
  if (mutating) {
    try {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      updates.push(body);
      assert.deepEqual(body, { expectedRevision: saved.grantRevision, workspaces: [] });
      saved = { ...saved, workspaces: [], grantRevision: saved.grantRevision + 1 };
      reply();
    } catch {
      invalidHubRequest = true;
      res.writeHead(400).end();
    }
    return;
  }
  if (req.method === "DELETE") {
    deletes++;
    if (revocation === null) req.socket.destroy();
    else res.writeHead(revocation).end(revocation === 204 ? undefined : privateHub);
    return;
  }
  lookups++;
  reply();
});
let browser;

try {
  await once(hub.listen(0, "127.0.0.1"), "listening");
  const origin = "http://127.0.0.1:" + hub.address().port;
  const install = workspaces => {
    saved = { version: 1, origin, id: worker, name, token: bearer, workspaces, grantRevision: 2 };
    writeFileSync(registration + ".new", JSON.stringify(saved), { mode: 0o600, flag: "wx" });
    renameSync(registration + ".new", registration);
  };
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const project = join(root, "sample-project");
  mkdirSync(project);
  cli("workspace", "create", project);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, endpoint, snapshot, cli);
  const { page } = owner;
  page.setDefaultTimeout(15000);
  await page.clock.install();
  const statusRequests = [];
  const disconnectRequests = [];
  const permissionRequests = [];
  const responses = new Map();
  let canRevokeExecution = false;
  let leaked = false;
  const watch = text => { leaked ||= containsSecret(text, [...secrets, registration]); };
  page.on("console", message => watch(message.text()));
  page.on("pageerror", error => watch(error.message));
  page.on("request", request => { watch(request.url()); watch(request.postData()); });
  page.on("websocket", ws => {
    ws.on("framereceived", ({ payload }) => {
      watch(payload);
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const message = JSON.parse(payload).message;
      if (message?.payload?.requestId) responses.set(message.payload.requestId, message);
      if (message?.type === "status" && message.payload?.status === "server_info" &&
          message.payload.features?.pilsnerHubRevokeExecutionAfterStatus === true) {
        canRevokeExecution = true;
      }
    });
    ws.on("framesent", ({ payload }) => {
      watch(payload);
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const message = JSON.parse(payload).message;
      if (message?.type === "hub.management.daemon.get_status.request") statusRequests.push(message);
      if (message?.type === "hub.management.daemon.disconnect.request") disconnectRequests.push(message);
      if (message?.type === "hub.management.daemon.permissions.update.request") permissionRequests.push(message);
    });
  });
  await page.goto("http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices");

  const field = name => page.getByTestId("hub-registration-" + name).filter({ visible: true }).first();
  const card = field("card");
  const check = field("check");
  const disconnect = field("disconnect");
  const revokeExecution = field("revoke-execution");
  const failure = field("failure");
  await expect(check).toBeVisible({ timeout: 20000 });
  assert.ok(owner.ticketCount() > 0);
  assert.ok(canRevokeExecution);
  assert.equal(statusRequests.length, 0, "Status was requested on mount");
  assert.equal(lookups, 0);
  await expect(revokeExecution).toHaveCount(0);

  let checks = 0;
  const refresh = async (...labels) => {
    await check.click();
    await expect.poll(() => statusRequests.length).toBe(++checks);
    const { requestId } = statusRequests.at(-1);
    await expect.poll(() => responses.get(requestId)?.type).toBe("hub.management.daemon.get_status.response");
    for (const label of labels) await expect(card).toContainText(label);
  };
  await refresh("Not registered");
  install([]);
  await refresh("Registered", "Presence only");
  await expect(revokeExecution).toHaveCount(0);
  install([workspaceId]);
  await refresh("Registered", "Can run automations in approved workspaces");

  const choose = async (control, accept, match) => {
    const confirmation = page.waitForEvent("dialog");
    const click = control.click();
    const dialog = await confirmation;
    const text = dialog.message();
    watch(text);
    if (accept) await dialog.accept();
    else await dialog.dismiss();
    await click;
    assert.equal(dialog.type(), "confirm");
    assert.ok(text.includes(origin), "Confirmation omitted the exact Hub origin");
    if (match) assert.match(text, match);
  };
  await choose(disconnect, false);
  assert.equal(disconnectRequests.length, 0, "Declining issued a disconnect");
  assert.equal(deletes, 0);
  assert.ok(existsSync(registration));

  let attempts = 0;
  for (const outcome of [null, 503, 204]) {
    revocation = outcome;
    await choose(disconnect, true);
    await expect.poll(() => disconnectRequests.length).toBe(++attempts);
    const { requestId, force } = disconnectRequests.at(-1);
    assert.equal(requestId, statusRequests.at(-1).requestId);
    assert.ok(force !== true);
    await expect.poll(() => responses.get(requestId)?.type).toBe(
      outcome === 204 ? "hub.management.daemon.disconnect.response" : "rpc_error",
    );
    assert.equal(deletes, attempts);
    if (outcome !== 204) {
      await expect(failure).toBeVisible();
      assert.ok(readFileSync(registration, "utf8") === JSON.stringify(saved), "Failed revocation changed local state");
      await refresh("Registered");
    } else {
      await expect.poll(() => existsSync(registration)).toBe(false);
      await refresh("Not registered");
    }
  }
  assert.equal(deletes, 3);
  assert.equal(lookups, 4);

  // Repeat with a mobile viewport and a fresh registration. Permission removal leaves it in place.
  await page.setViewportSize({ width: 390, height: 844 });
  install([workspaceId, workspaceId + "-second"]);
  await refresh("Registered", "Can run automations in approved workspaces");
  const revokeBounds = await revokeExecution.boundingBox();
  assert.ok(revokeBounds && revokeBounds.x >= 0 && revokeBounds.x + revokeBounds.width <= 390,
    "Permission action must fit on a narrow screen");
  await choose(revokeExecution, false, /all workspaces.*stays registered/s);
  assert.deepEqual(permissionRequests, []);
  assert.deepEqual(updates, []);
  assert.ok(readFileSync(registration, "utf8") === JSON.stringify(saved));

  await page.clock.fastForward(31_000);
  await expect(revokeExecution).toBeDisabled();
  await expect(disconnect).toBeDisabled();
  await expect(card).toContainText("Check status again before making another change.");
  assert.deepEqual(permissionRequests, []);
  assert.deepEqual(updates, []);
  assert.equal(lookups, 5, "Expiry refreshed the registration automatically");

  await refresh("Registered", "Can run automations in approved workspaces");
  const reviewed = statusRequests.at(-1).requestId;
  const lookupsBeforeConfirm = lookups;
  await choose(revokeExecution, true, /all workspaces.*stays registered/s);
  await expect.poll(() => responses.get(reviewed)?.type)
    .toBe("hub.management.daemon.permissions.update.response");
  assert.deepEqual(permissionRequests, [{
    type: "hub.management.daemon.permissions.update.request", requestId: reviewed,
    grant: [], revoke: ["hub.execute"],
  }]);
  assert.deepEqual(updates, [{ expectedRevision: 2, workspaces: [] }]);
  assert.equal(lookups, lookupsBeforeConfirm + 1, "Permission update did not reverify the registration");
  assert.equal(deletes, 3, "Permission removal disconnected the Hub");
  const receipt = responses.get(reviewed).payload;
  assert.equal(receipt.status.state, "connected");
  assert.equal(receipt.status.hubOrigin, origin);
  assert.deepEqual(receipt.status.permissions, []);
  const local = JSON.parse(readFileSync(registration, "utf8"));
  assert.ok(local.id === worker && local.token === bearer && local.grantRevision === 3 &&
    Array.isArray(local.workspaces) && local.workspaces.length === 0,
  "Permission removal changed the registration identity or failed to persist the empty grant");
  await expect(card).toContainText("Presence only");
  await expect(card).toContainText("Execution access removed. This host is still registered.");
  await expect(revokeExecution).toHaveCount(0);
  await expect(disconnect).toBeDisabled();
  assert.equal(statusRequests.length, checks, "Receipt silently fetched a new review");
  await refresh("Registered", "Presence only");
  await expect(disconnect).toBeEnabled();
  assert.equal(deletes, 3);
  assert.equal(invalidHubRequest, false, "Unexpected Hub request");
  watch(await page.locator("body").innerText());
  watch(JSON.stringify(await context.storageState({ indexedDB: true })));
  watch(await page.evaluate(() => JSON.stringify(sessionStorage)));
  assert.equal(leaked, false, "Private Hub data reached the renderer, browser storage or browser logs");
  assert.equal(containsSecret(readFileSync(join(home, "logs/daemon.log"), "utf8")), false,
    "Private Hub data reached daemon logs");
  console.log("PASS: owner Hub status, disconnect, permission cancellation and expiry, presence-only receipt, fresh review, and privacy");
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) cli("daemon", "stop");
    } finally {
      if (hub.listening) await new Promise(resolve => { hub.close(resolve); hub.closeAllConnections(); });
      rmSync(root, { recursive: true, force: true });
    }
  }
}
