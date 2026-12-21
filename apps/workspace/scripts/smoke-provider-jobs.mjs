// Exercise the native job track as a local owner on an isolated Rust daemon.
import { desktopOwner } from "./test-support/desktop-owner.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const peer = resolve(process.env.PILSNER_PROVIDER_JOBS_PEER ??
  fileURLToPath(new URL("../../../tests/provider_jobs_peer.py", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace app first");
assert.ok(existsSync(peer), "The synthetic provider jobs peer is required");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
  : import.meta.url);
const { chromium, expect } = require("@playwright/test");

const root = mkdtempSync(join(tmpdir(), "pilsner-browser-provider-jobs-"));
const home = join(root, "home");
const checkout = join(root, "Native Job Orchard");
const endpointFile = join(home, "runtime/endpoint.json");
const privateCommand = "fixture-private-provider-command";
const nativeIdentity = "fixture-private-native-job";
const excluded = ["Child fixture", "Workflow fixture"];
const livePrompt = "Report fixture jobs";
const updateType = "agent.background_work.update";
const listType = "agent.background_work.list.response";
const stopType = "agent.background_work.stop.request";
const environment = {
  PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env: environment, encoding: "utf8", timeout: 40_000,
}));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));

function stage(adapter, count) {
  const path = join(root, adapter + ".stage");
  const draft = path + ".new";
  writeFileSync(draft, String(count), { mode: 0o600 });
  renameSync(draft, path);
}

let browser, page, owner;
let phase = "starting disposable daemon";
let stopRequests = 0;
let ownerAuth = false;
let stopFeature = false;
let leakedCommand = false;
const inventories = [];
const pageErrors = [];
const externalOrigins = new Set();

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["codex", "copilot", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      ...Object.fromEntries(["claude", "omp"].map(name => [name, {
        command: "/usr/bin/python3", args: ["-B", peer, root, name],
        probe: false, timeoutSeconds: 180,
      }])),
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const origin = "http://" + endpoint.listen;
  const { id: workspaceId } = cli("workspace", "create", checkout);
  const agents = Object.fromEntries(["claude", "omp"].map(provider => [
    provider,
    rpc("agent.create", { workspaceId, provider, title: "Native jobs fixture " + provider }).id,
  ]));

  phase = "connecting Chromium as a desktop owner";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1440, height: 960 }, locale: "en-US", serviceWorkers: "block",
  });
  owner = await desktopOwner(context, endpoint, snapshot, cli);
  page = owner.page;
  page.setDefaultTimeout(15_000);
  page.on("pageerror", error => pageErrors.push(error.name));
  page.on("request", request => {
    const url = new URL(request.url());
    if (["http:", "https:"].includes(url.protocol) && url.origin !== origin)
      externalOrigins.add(url.origin);
  });
  page.on("websocket", socket => {
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const frame = JSON.parse(payload);
      if (frame.type === "hello" && frame.auth?.kind === "localCredential") ownerAuth = true;
      if (frame.message?.type === stopType) stopRequests++;
    });
    socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      if (payload.includes(privateCommand)) leakedCommand = true;
      const { message } = JSON.parse(payload);
      if (message?.type === "status" && message.payload?.status === "server_info" &&
          message.payload?.features?.agentBackgroundWorkStop === true) stopFeature = true;
      if ([listType, updateType].includes(message?.type) &&
          Object.values(agents).includes(message.payload?.agentId)) inventories.push(message);
    });
  });
  await page.goto(origin);
  await expect(page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Native Job Orchard", visible: true }).first()).toBeVisible();
  assert.ok(ownerAuth && owner.ticketCount() > 0, "Chromium must authenticate as a desktop owner");

  const pill = () => page.getByTestId("background-work").filter({ visible: true });
  const panel = () => page.getByTestId("background-work-panel").filter({ visible: true });
  const text = (scope, value) => scope.getByText(value, { exact: true }).filter({ visible: true });
  const showPanel = async () => {
    await expect(pill()).toHaveCount(1);
    if (await pill().getAttribute("aria-expanded") !== "true") await pill().click();
    await expect(panel()).toBeVisible();
  };

  async function rows(agentId, index, { shell, monitor = true, source } = {}) {
    const description = "Check fixture " + shell;
    await expect.poll(() => inventories.slice(index).some(({ type, payload }) =>
      (!source || source === type) && payload.agentId === agentId &&
      payload.items?.some(item => item.description === description)),
    { message: "Missing scoped native job roster" }).toBe(true);
    const { payload } = inventories.slice(index).find(({ type, payload }) =>
      (!source || source === type) && payload.agentId === agentId &&
      payload.items?.some(item => item.description === description));
    assert.equal(payload.items.length, monitor ? 2 : 1);
    assert.equal(payload.items.find(item => item.kind === "shell")?.description, description);
    if (monitor) assert.equal(payload.items.find(item => item.kind === "monitor")?.description, "Monitor fixture");
    for (const item of payload.items) {
      assert.ok(item.id && !item.id.includes(nativeIdentity), "Expected an opaque browser-facing job ID");
      assert.ok(!("command" in item) && !("stopToken" in item) && item.canStop !== true,
        "Native rows must omit command and stop authority");
    }
    await expect(text(panel(), description)).toBeVisible();
    await expect(text(panel(), "Monitor fixture")).toHaveCount(monitor ? 1 : 0);
    await expect(panel().getByRole("button", { name: /^Stop(?: |$)/i })).toHaveCount(0);
    for (const value of excluded) await expect(text(panel(), value)).toHaveCount(0);
    return Object.fromEntries(payload.items.map(({ kind, id, startedAt }) => [kind, { id, startedAt }]));
  }

  async function cleared(agentId, since) {
    await expect.poll(() => inventories.slice(since).some(({ type, payload }) =>
      type === updateType && payload.agentId === agentId && payload.items?.length === 0),
    { message: "Missing scoped empty native roster" }).toBe(true);
    await expect(pill()).toHaveCount(0);
    await expect(panel()).toHaveCount(0);
  }

  for (const [adapter, agentId] of Object.entries(agents)) {
    phase = "opening idle " + adapter + " agent";
    await page.goto(origin + "/h/" + endpoint.serverId + "/agent/" + agentId);
    await expect(page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first())
      .toBeVisible();
    await expect(pill()).toHaveCount(0);
    phase = "opening the live " + adapter + " native job panel";
    const beforeStart = inventories.length;
    cli("agent", "send", agentId, "--no-wait", livePrompt);
    await showPanel();
    const original = await rows(agentId, beforeStart, { shell: 0 });

    phase = "updating the held " + adapter + " roster";
    let before = inventories.length;
    stage(adapter, 2);
    const edited = await rows(agentId, before, { shell: 2, source: updateType });
    assert.deepEqual(edited, original, "A held description edit replaced the active job identity");
    await expect(text(panel(), "Check fixture 0")).toHaveCount(0);

    if (adapter === "claude") {
      phase = "showing Claude's explicit empty roster during the live turn";
      before = inventories.length;
      stage(adapter, 3);
      await cleared(agentId, before);
      assert.equal(rpc("agent.get", { id: agentId }).status, "running");

      phase = "opening the replacement Claude job";
      before = inventories.length;
      stage(adapter, 4);
      await showPanel();
      const replacement = await rows(agentId, before, { shell: 4, monitor: false, source: updateType });
      assert.notEqual(replacement.shell.id, original.shell.id);
      before = inventories.length;
      stage(adapter, 5);
    } else {
      phase = "clearing OMP native jobs on cancellation";
      before = inventories.length;
      cli("agent", "stop", agentId);
    }
    await cleared(agentId, before);
    assert.notEqual(cli("wait", agentId).status, "running");
    assert.ok(!(await page.locator("body").innerText()).includes(privateCommand),
      "Private provider command is visible in Chromium");
  }

  assert.ok(stopFeature, "The owner fixture must retain support for stoppable background work");
  assert.equal(stopRequests, 0);
  assert.equal(leakedCommand, false, "Private provider command escaped in a browser frame");
  assert.deepEqual(pageErrors, []);
  assert.deepEqual([...externalOrigins], []);
  console.log("PASS: Chromium displayed read-only Claude and OMP jobs, kept held edits live, and cleared empty, completed, and cancelled rosters without disclosing commands.");
} catch (error) {
  console.error("Phase:", phase, { observedRosters: inventories.length, stopRequests,
    pageErrors, externalOrigins: [...externalOrigins], ownerAuth, stopFeature, leakedCommand });
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) cli("daemon", "stop");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
