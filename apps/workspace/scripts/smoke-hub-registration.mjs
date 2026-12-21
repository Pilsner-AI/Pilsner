// Verify explicit desktop owner status and revocation against a disposable loopback Hub.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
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
let invalidHubRequest = false;
const hub = createServer((req, res) => {
  if (req.url !== "/v1/workers/" + worker || req.headers.authorization !== "Bearer " + bearer ||
      !["GET", "DELETE"].includes(req.method)) {
    invalidHubRequest = true;
    res.writeHead(404).end();
    return;
  }
  if (req.method === "DELETE") {
    deletes++;
    if (revocation === null) req.socket.destroy();
    else res.writeHead(revocation).end(revocation === 204 ? undefined : privateHub);
    return;
  }
  lookups++;
  const { id, workspaces, grantRevision } = saved;
  res.writeHead(200, { "Content-Type": "application/json" })
    .end(JSON.stringify({ id, name, workspaces, grantRevision, internal: privateHub }));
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
  const statusRequests = [];
  const disconnectRequests = [];
  const responses = new Map();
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
      if (message?.payload?.requestId) responses.set(message.payload.requestId, message.type);
    });
    ws.on("framesent", ({ payload }) => {
      watch(payload);
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const message = JSON.parse(payload).message;
      if (message?.type === "hub.management.daemon.get_status.request") statusRequests.push(message);
      if (message?.type === "hub.management.daemon.disconnect.request") disconnectRequests.push(message);
    });
  });
  await page.goto("http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices");

  const field = name => page.getByTestId("hub-registration-" + name).filter({ visible: true }).first();
  const card = field("card");
  const check = field("check");
  const disconnect = field("disconnect");
  const failure = field("failure");
  await expect(check).toBeVisible({ timeout: 20000 });
  assert.ok(owner.ticketCount() > 0);
  assert.equal(statusRequests.length, 0, "Status was requested on mount");
  assert.equal(lookups, 0);

  let checks = 0;
  const refresh = async (...labels) => {
    await check.click();
    await expect.poll(() => statusRequests.length).toBe(++checks);
    const { requestId } = statusRequests.at(-1);
    await expect.poll(() => responses.get(requestId)).toBe("hub.management.daemon.get_status.response");
    for (const label of labels) await expect(card).toContainText(label);
  };
  await refresh("Not registered");
  install([]);
  await refresh("Registered", "Presence only");
  install([workspaceId]);
  await refresh("Registered", "Can run automations in approved workspaces");

  const choose = async accept => {
    const confirmation = page.waitForEvent("dialog");
    const click = disconnect.click();
    const dialog = await confirmation;
    assert.equal(dialog.type(), "confirm");
    assert.ok(dialog.message().includes(origin), "Confirmation omitted the exact Hub origin");
    watch(dialog.message());
    if (accept) await dialog.accept();
    else await dialog.dismiss();
    await click;
  };
  await choose(false);
  assert.equal(disconnectRequests.length, 0, "Declining issued a disconnect");
  assert.equal(deletes, 0);
  assert.ok(existsSync(registration));

  let attempts = 0;
  for (const outcome of [null, 503, 204]) {
    revocation = outcome;
    await choose(true);
    await expect.poll(() => disconnectRequests.length).toBe(++attempts);
    const { requestId, force } = disconnectRequests.at(-1);
    assert.equal(requestId, statusRequests.at(-1).requestId);
    assert.ok(force !== true);
    await expect.poll(() => responses.get(requestId)).toBe(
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
  assert.equal(invalidHubRequest, false, "Unexpected Hub request");
  watch(await page.locator("body").innerText());
  watch(JSON.stringify(await context.storageState({ indexedDB: true })));
  watch(await page.evaluate(() => JSON.stringify(sessionStorage)));
  assert.equal(leaked, false, "Private Hub data reached the renderer, browser storage or browser logs");
  assert.equal(containsSecret(readFileSync(join(home, "logs/daemon.log"), "utf8")), false,
    "Private Hub data reached daemon logs");
  console.log("PASS: desktop owner Hub status, declined and confirmed disconnect, failed revocation retention, and privacy");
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
