// Register a presence-only worker through the local owner UI and a synthetic loopback Hub.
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
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const root = mkdtempSync(join(tmpdir(), "pilsner-hub-enrollment-"));
const home = join(root, "home");
const endpointFile = join(home, "runtime/endpoint.json");
const registration = join(home, "hub-worker.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 60_000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8" },
}));

const enrollmentToken = randomBytes(32).toString("hex");
const workerToken = randomBytes(32).toString("hex");
const worker = randomUUID();
const secrets = [enrollmentToken, workerToken];
const requests = [];
const remote = [];
let workerName;
let unexpectedHubRequest = false;
let exposed = false;
const watch = value => {
  if (typeof value === "string" && secrets.some(secret => value.includes(secret))) exposed = true;
};
const hub = createServer(async (req, res) => {
  const json = (code, value) => res.writeHead(code, { "Content-Type": "application/json" })
    .end(JSON.stringify(value));
  try {
    if (req.method === "POST" && req.url === "/v1/workers/enroll" && !workerName &&
        req.headers.authorization === "Bearer " + enrollmentToken) {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      assert.deepEqual(Object.keys(body).sort(), ["name", "workspaces"]);
      assert.match(body.name, /^daemon-[a-f0-9]{32}$/);
      assert.deepEqual(body.workspaces, []);
      workerName = body.name;
      remote.push("enroll");
      return json(201, { id: worker, token: workerToken });
    }
    if (workerName && req.method === "GET" && req.url === "/v1/workers/" + worker &&
        req.headers.authorization === "Bearer " + workerToken) {
      remote.push("verify");
      return json(200, { id: worker, name: workerName, workspaces: [], grantRevision: 0, lastSeenMs: null });
    }
  } catch {
    // Report malformed fixture requests without reproducing headers or bodies.
  }
  unexpectedHubRequest = true;
  return json(400, {});
});

const statusType = "hub.management.daemon.get_status";
const connectType = "hub.management.daemon.connect";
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
  cli("daemon", "start", "--web", web);
  const checkout = join(root, "fixture-workspace");
  mkdirSync(checkout);
  cli("workspace", "create", checkout);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1400, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, endpoint, snapshot, cli);
  const { page } = owner;
  page.setDefaultTimeout(15_000);
  await page.clock.install();
  const replies = new Map();
  let canEnroll = false;
  page.on("console", message => watch(message.text()));
  page.on("pageerror", error => watch(error.message));
  page.on("request", request => { watch(request.url()); watch(request.postData()); });
  page.on("websocket", ws => {
    ws.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const message = JSON.parse(payload).message;
      if (message?.type === connectType + ".request") {
        const { type, token, ...fields } = message;
        requests.push({ type, tokenMatches: token === enrollmentToken, ...fields });
      } else {
        watch(payload);
        if (message?.type?.startsWith("hub.management.daemon.")) requests.push(message);
      }
    });
    ws.on("framereceived", ({ payload }) => {
      watch(payload);
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "status" && message.payload?.status === "server_info" &&
          message.payload.features?.pilsnerHubEnrollAfterStatus === true) canEnroll = true;
      if (message?.payload?.requestId) replies.set(message.payload.requestId, message);
    });
  });
  await page.goto("http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices");
  const field = name => page.getByTestId("hub-registration-" + name).filter({ visible: true }).first();
  const card = field("card");
  const check = field("check");
  const enroll = field("enroll");
  const form = field("enrollment-form");
  const input = field("enrollment-origin");
  const token = field("enrollment-token");
  const submit = field("enrollment-submit");
  await expect(check).toBeVisible();
  assert.ok(canEnroll && owner.ticketCount() > 0);
  await expect(enroll).toHaveCount(0);
  assert.deepEqual(requests, []);
  assert.deepEqual(remote, []);

  async function refresh(label) {
    const count = requests.length;
    await check.click();
    await expect.poll(() => requests.length).toBe(count + 1);
    const request = requests.at(-1);
    assert.equal(request.type, statusType + ".request");
    await expect.poll(() => replies.get(request.requestId)?.type).toBe(statusType + ".response");
    await expect(card).toContainText(label);
    return request.requestId;
  }
  async function choose(accept) {
    const confirmation = page.waitForEvent("dialog").then(async dialog => {
      const text = dialog.message();
      if (accept) await dialog.accept();
      else await dialog.dismiss();
      return text;
    });
    const [text] = await Promise.all([confirmation, submit.click()]);
    assert.ok(text.includes(origin) && text.includes("presence only") && !text.includes(enrollmentToken),
      "Confirmation must show the origin and scope without the enrollment token");
    await expect(form).toHaveCount(0);
  }
  async function fill(url) {
    await expect(token).toHaveAttribute("type", "password");
    await input.fill(url);
    await token.fill(enrollmentToken);
  }

  await refresh("Not registered");
  await enroll.click();
  await fill("http://example.invalid/path");
  await submit.click();
  await expect(form).toContainText("Enter an HTTPS origin");
  await input.fill(origin + "/");
  await choose(false);
  assert.equal(requests.length, 1);
  assert.deepEqual(remote, []);
  await enroll.click();
  await expect(token).toHaveValue("");
  await fill(origin);
  await field("enrollment-cancel").click();
  await expect(form).toHaveCount(0);

  await page.setViewportSize({ width: 390, height: 844 });
  await enroll.click();
  await fill(origin);
  const bounds = await token.boundingBox();
  assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= 390, "Token input overflows narrow screen");
  await page.clock.fastForward(31_000);
  await expect(form).toHaveCount(0);
  await expect(enroll).toBeDisabled();
  assert.equal(requests.length, 1, "Expiry sent another status or enrollment request");
  assert.deepEqual(remote, []);
  assert.ok(!existsSync(registration));

  const reviewed = await refresh("Not registered");
  await enroll.click();
  await expect(token).toHaveValue("");
  await fill(origin + "/");
  await choose(true);
  await expect.poll(() => replies.get(reviewed)?.type).toBe(connectType + ".response");
  assert.deepEqual(requests.at(-1), {
    type: connectType + ".request", requestId: reviewed, hubUrl: origin,
    permissions: [], tokenMatches: true,
  });
  assert.equal(requests.length, 3);
  assert.deepEqual(remote, ["enroll", "verify"]);
  assert.equal(unexpectedHubRequest, false);
  const receipt = replies.get(reviewed).payload.status;
  assert.equal(receipt.state, "connected");
  assert.equal(receipt.daemonId, worker);
  assert.equal(receipt.hubOrigin, origin);
  assert.deepEqual(receipt.permissions, []);
  const local = JSON.parse(readFileSync(registration, "utf8"));
  assert.ok(local.id === worker && local.token === workerToken && local.workspaces.length === 0 &&
    local.grantRevision === 0, "Daemon did not persist the presence-only registration");
  await expect(card).toContainText("Registered for presence only.");
  await expect(field("disconnect")).toBeDisabled();
  await refresh("Presence only");
  await expect(field("disconnect")).toBeEnabled();
  assert.deepEqual(remote, ["enroll", "verify", "verify"]);
  watch(page.url());
  watch(await page.locator("body").innerText());
  watch(JSON.stringify(await context.storageState({ indexedDB: true })));
  watch(await page.evaluate(() => JSON.stringify(sessionStorage)));
  watch(readFileSync(join(home, "logs/daemon.log"), "utf8"));
  assert.equal(exposed, false, "Enrollment or worker credentials escaped into browser state or logs");
  console.log("PASS: owner reviewed, cancelled and expired enrollment, then registered presence only with no execution grant");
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
