import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const bin = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const root = mkdtempSync(join(tmpdir(), "pilsner-hub-workspace-grant-"));
const home = join(root, "host");
const endpointFile = join(home, "runtime/endpoint.json");
const registration = join(home, "hub-worker.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const cli = (...args) => JSON.parse(execFileSync(bin, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 60_000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8" },
}));

const worker = randomUUID();
const bearer = randomBytes(32).toString("hex");
const operatorToken = randomBytes(32).toString("hex");
const name = "fixture-workspace-worker";
const workerPath = "/v1/workers/" + worker;
const statusType = "hub.management.daemon.get_status";
const grantType = "hub.management.daemon.permissions.update";
const calls = [];
let revision = 2, granted = [], selectedId, invalidHubRequest = false, leaked = false;
const watch = value => {
  if (typeof value === "string" && [bearer, operatorToken].some(secret => value.includes(secret)))
    leaked = true;
};
const hub = createServer(async (req, res) => {
  const sendWorker = () => res.writeHead(200, { "Content-Type": "application/json" })
    .end(JSON.stringify({ id: worker, name, workspaces: granted, grantRevision: revision, lastSeenMs: null }));
  try {
    if (req.headers.authorization === "Bearer " + bearer) {
      if (req.method === "GET" && req.url === workerPath) {
        calls.push("GET");
        return sendWorker();
      }
      if (req.method === "PUT" && req.url === workerPath + "/permissions" && revision === 2) {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        const { expectedRevision, workspaces, enrollmentToken, ...extra } =
          JSON.parse(Buffer.concat(chunks).toString("utf8"));
        assert.deepEqual({ expectedRevision, workspaces, extra,
          tokenMatches: enrollmentToken === operatorToken }, {
          expectedRevision: 2, workspaces: [selectedId], extra: {}, tokenMatches: true,
        });
        calls.push("PUT");
        granted = workspaces;
        revision++;
        return sendWorker();
      }
    }
  } catch {
    // Never put authorization data or bodies in fixture diagnostics.
  }
  invalidHubRequest = true;
  return res.writeHead(400).end();
});

let browser;
try {
  await once(hub.listen(0, "127.0.0.1"), "listening");
  const origin = "http://127.0.0.1:" + hub.address().port;
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  writeFileSync(registration, JSON.stringify({
    version: 1, origin, id: worker, name, token: bearer, workspaces: [], grantRevision: 2,
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const workspace = label => {
    const path = join(root, label);
    mkdirSync(path);
    return { id: cli("workspace", "create", path, "--name", label).id, path, label };
  };
  const chosen = workspace("Approval candidate");
  const excluded = workspace("Keep restricted");
  const archived = workspace("Archived workspace fixture");
  cli("workspace", "archive", archived.id);
  selectedId = chosen.id;
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, endpoint, snapshot, cli);
  const { page } = owner;
  page.setDefaultTimeout(15_000);
  await page.clock.install();
  const statuses = [], grants = [], replies = new Map();
  let capability = false;
  page.on("console", message => watch(message.text()));
  page.on("pageerror", error => watch(error.message));
  page.on("request", request => { watch(request.url()); watch(request.postData()); });
  page.on("websocket", ws => {
    ws.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === grantType + ".request") {
        const { pilsnerWorkspaceGrant, ...envelope } = message;
        const { enrollmentToken, ...scope } = pilsnerWorkspaceGrant ?? {};
        grants.push({ ...envelope, ...scope, tokenMatches: enrollmentToken === operatorToken });
      } else {
        watch(payload);
        if (message?.type === statusType + ".request") statuses.push(message.requestId);
      }
    });
    ws.on("framereceived", ({ payload }) => {
      watch(payload);
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "status" && message.payload?.status === "server_info" &&
          message.payload.features?.pilsnerHubGrantWorkspacesAfterStatus === true) capability = true;
      if (message?.payload?.requestId) replies.set(message.payload.requestId, message);
    });
  });

  await page.goto("http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices");
  const field = key => page.getByTestId("hub-registration-" + key).filter({ visible: true }).first();
  const card = field("card"), check = field("check"), open = field("grant"), form = field("grant-form");
  const token = field("grant-token"), submit = field("grant-submit");
  const row = id => field("grant-workspace-" + id);
  await expect(check).toBeVisible();
  assert.ok(capability && owner.ticketCount() > 0);
  await expect(open).toHaveCount(0);
  assert.deepEqual(calls, []);

  async function refresh(label) {
    const n = statuses.length;
    await check.click();
    await expect.poll(() => statuses.length).toBe(n + 1);
    await expect.poll(() => replies.get(statuses[n])?.type).toBe(statusType + ".response");
    await expect(card).toContainText(label);
    return statuses[n];
  }
  async function prepare() {
    await open.click();
    await expect(row(chosen.id)).toContainText(chosen.path);
    await expect(row(excluded.id)).toContainText(excluded.path);
    await expect(row(archived.id)).toHaveCount(0);
    await expect(form.getByRole("checkbox", { checked: true })).toHaveCount(0);
    await expect(submit).toBeDisabled();
    await expect(token).toHaveValue("");
    await expect(token).toHaveAttribute("type", "password");
    await row(chosen.id).click();
    await token.fill(operatorToken);
  }
  async function choose(accept) {
    const confirmation = page.waitForEvent("dialog").then(async dialog => {
      const text = dialog.message();
      if (accept) await dialog.accept();
      else await dialog.dismiss();
      return text;
    });
    const [text] = await Promise.all([confirmation, submit.click()]);
    assert.ok(text.includes(origin) && text.includes(chosen.path) && text.includes(chosen.id) &&
      !text.includes(excluded.label) && !text.includes(operatorToken),
    "Approval did not identify exactly the reviewed origin and selected workspace");
    await expect(form).toHaveCount(0);
  }

  await refresh("Presence only");
  await prepare();
  await choose(false);
  await prepare();
  await page.clock.fastForward(31_000);
  await expect(form).toHaveCount(0);
  await expect(open).toBeDisabled();
  assert.deepEqual(grants, []);
  assert.deepEqual(calls, ["GET"]);

  const reviewed = await refresh("Presence only");
  await prepare();
  await choose(true);
  await expect.poll(() => replies.get(reviewed)?.type).toBe(grantType + ".response");
  assert.deepEqual(grants, [{
    type: grantType + ".request", requestId: reviewed, grant: ["hub.execute"], revoke: [],
    workspaceIds: [chosen.id], tokenMatches: true,
  }]);
  assert.deepEqual(calls, ["GET", "GET", "GET", "PUT"]);
  const receipt = replies.get(reviewed).payload.status;
  assert.deepEqual([receipt.state, receipt.daemonId, receipt.hubOrigin, receipt.permissions],
    ["connected", worker, origin, ["hub.execute"]]);
  const local = readFileSync(registration, "utf8");
  const saved = JSON.parse(local);
  assert.ok(saved.id === worker && saved.token === bearer && saved.grantRevision === 3 &&
    !local.includes(operatorToken), "Approval did not preserve the private registration");
  assert.deepEqual(saved.workspaces, [chosen.id]);
  await expect(card).toContainText("Workspace execution access approved.");
  await expect(open).toHaveCount(0);
  await expect(field("disconnect")).toBeDisabled();
  await refresh("Can run automations in approved workspaces");
  await expect(field("disconnect")).toBeEnabled();
  await expect(open).toHaveCount(0);
  assert.deepEqual(calls, ["GET", "GET", "GET", "PUT", "GET"]);
  watch(await page.locator("body").innerText());
  watch(JSON.stringify(await context.storageState({ indexedDB: true })));
  watch(await page.evaluate(() => JSON.stringify(sessionStorage)));
  watch(readFileSync(join(home, "logs/daemon.log"), "utf8"));
  assert.ok(!invalidHubRequest && !leaked, "Unexpected Hub request or secret exposure");
  console.log("PASS: owner cancelled and expired a workspace approval, then granted only the selected workspace");
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) cli("daemon", "stop", "--timeout", "45");
    } finally {
      if (hub.listening) await new Promise(resolve => { hub.close(resolve); hub.closeAllConnections(); });
      rmSync(root, { recursive: true, force: true });
    }
  }
}
