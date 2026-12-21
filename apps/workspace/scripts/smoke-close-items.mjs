import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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

const root = mkdtempSync(join(tmpdir(), "pilsner-browser-close-items-"));
const home = join(root, "home");
const checkout = join(root, "Bulk Close Fixture");
const endpointFile = join(home, "runtime/endpoint.json");
const workerFile = join(home, "runtime/worker.json");
const env = {
  HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", SHELL: "/bin/sh", LANG: "C.UTF-8",
  ENV: "/dev/null", TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env, encoding: "utf8", timeout: 60_000,
}));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const requestType = "close_items_request";
const responseType = "close_items_response";
const sent = [];
const replies = [];
const pageErrors = [];
let browser, page;
let supported = false;
let phase = "starting the disposable daemon";

function start() {
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  return endpoint;
}

function stop() {
  cli("daemon", "stop", "--timeout", "45");
  assert.ok(!existsSync(endpointFile), "Stopped fixture left its endpoint record");
}

function stopFixtureWorker() {
  if (process.platform !== "linux" || !existsSync(workerFile)) return;
  try {
    // The terminal worker survives a daemon restart. Its argv must name this fixture's record.
    const { pid } = JSON.parse(readFileSync(workerFile, "utf8"));
    if (Number.isSafeInteger(pid) && pid > 0 &&
        readFileSync("/proc/" + pid + "/cmdline", "utf8").split("\0").includes(workerFile))
      process.kill(pid, "SIGTERM");
  } catch (error) {
    if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
  }
}

async function connect(endpoint) {
  const context = await browser.newContext({
    viewport: { width: 1680, height: 960 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, endpoint, snapshot, cli);
  page = owner.page;
  page.setDefaultTimeout(15_000);
  page.on("pageerror", error => pageErrors.push(error.name));
  let ownerHello = false;
  page.on("websocket", socket => {
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { type, auth, message } = JSON.parse(payload);
      if (type === "hello" && auth?.kind === "localCredential") ownerHello = true;
      if ([requestType, "archive_agent_request", "kill_terminal_request"].includes(message?.type))
        sent.push(message);
    });
    socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "status" && message.payload?.status === "server_info" &&
          message.payload.features?.pilsnerCloseItems === true) supported = true;
      if (message?.type === responseType ||
          (message?.type === "rpc_error" && message.payload?.requestType === requestType))
        replies.push(message);
    });
  });
  await page.goto("http://" + endpoint.listen);
  await expect(page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Bulk Close Fixture", visible: true }).first()).toBeVisible();
  assert.ok(ownerHello && owner.ticketCount() > 0, "Chromium must authenticate with an owner ticket");
  return context;
}

const visible = locator => locator.filter({ visible: true });
const agentTab = id => visible(page.getByTestId("workspace-tab-agent_" + id));
const pane = () => page.getByTestId("workspace-pane-main");

async function closeOtherTabs(anchor, confirm) {
  await anchor.click({ button: "right" });
  const action = page.getByRole("menuitem", { name: "Close other tabs", exact: true });
  const confirmation = page.waitForEvent("dialog").then(async dialog => {
    const detail = [dialog.type(), dialog.message()];
    await (confirm ? dialog.accept() : dialog.dismiss());
    return detail;
  });
  const [detail] = await Promise.all([confirmation, action.click()]);
  assert.equal(detail[0], "confirm");
  assert.match(detail[1], /^Close other tabs\?/);
  assert.match(detail[1], /archive 2 agent\(s\) and close 1 terminal\(s\)/);
}

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      codex: { command: "/bin/false", probe: false },
    },
  }), { mode: 0o600 });
  const endpoint = start();
  const { id: workspaceId } = cli("workspace", "create", checkout);
  // An agent created without a prompt is an idle stored record. No provider runs.
  const [keep, ...archived] = ["Keep fixture", "Archive fixture A", "Archive fixture B"]
    .map(title => rpc("agent.create", { workspaceId, provider: "codex", title }).id);
  const ids = values => values.map(({ id }) => id).sort();
  const assertStored = expected => {
    assert.deepEqual(ids(cli("agent", "list", "--archived")), [...expected].sort());
    assert.deepEqual(ids(cli("agent", "list")),
      (expected.length ? [keep] : [keep, ...archived]).sort());
  };
  const terminalIds = () => ids(cli("terminal", "ls", "--workspace", workspaceId));
  const workspaceUrl = ({ listen, serverId }) =>
    "http://" + listen + "/h/" + encodeURIComponent(serverId) +
    "/workspace/" + encodeURIComponent(workspaceId);

  phase = "opening the stored fixture agents in one pane";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await connect(endpoint);
  assert.ok(supported, "The owner connection did not advertise pilsnerCloseItems");
  const url = workspaceUrl(endpoint);
  for (const id of [keep, ...archived]) {
    await page.goto(url + "?open=" + encodeURIComponent("agent:" + id));
    await page.waitForURL(url);
    await expect(agentTab(id)).toBeVisible();
  }
  for (const id of [keep, ...archived]) await expect(agentTab(id)).toBeVisible();

  phase = "opening one disposable terminal in the same pane";
  await visible(pane().getByTestId("workspace-new-tab-button")).first().click();
  await visible(page.getByTestId("workspace-new-tab-menu-terminal")).click();
  const anyTerminal = visible(pane().locator('[data-testid^="workspace-tab-terminal_"]'));
  await expect(anyTerminal).toHaveCount(1);
  const liveTerminals = terminalIds();
  assert.equal(liveTerminals.length, 1, "Expected one browser terminal in the host workspace");
  const [terminalId] = liveTerminals;
  const terminalTab = visible(pane().getByTestId("workspace-tab-terminal_" + terminalId));
  await expect(terminalTab).toBeVisible();
  const anchor = agentTab(keep);
  await anchor.click();

  phase = "cancelling the bulk confirmation";
  await closeOtherTabs(anchor, false);
  assert.deepEqual(sent, [], "Cancelling emitted a destructive request");
  for (const id of [keep, ...archived]) await expect(agentTab(id)).toBeVisible();
  await expect(terminalTab).toBeVisible();
  assertStored([]);
  assert.deepEqual(terminalIds(), [terminalId]);

  phase = "confirming a single mixed close and observing the reply";
  await closeOtherTabs(anchor, true);
  await expect.poll(() => replies.length).toBe(1);
  assert.deepEqual(sent.map(({ type }) => type), [requestType]);
  const [request] = sent;
  assert.ok(request.requestId);
  assert.deepEqual([...request.agentIds].sort(), [...archived].sort());
  assert.deepEqual(request.terminalIds, [terminalId]);
  const [reply] = replies;
  assert.equal(reply.type, responseType);
  assert.equal(reply.payload.requestId, request.requestId);
  assert.deepEqual(reply.payload.agents.map(({ agentId }) => agentId).sort(), [...archived].sort());
  assert.ok(reply.payload.agents.every(({ archivedAt }) => Number.isFinite(Date.parse(archivedAt))));
  assert.deepEqual(reply.payload.terminals, [{ terminalId, success: true }]);
  for (const id of archived) await expect(agentTab(id)).toHaveCount(0);
  await expect(terminalTab).toHaveCount(0);
  await expect(anchor).toBeVisible();
  assertStored(archived);
  assert.deepEqual(terminalIds(), []);

  phase = "checking the archive from a fresh browser after daemon restart";
  await context.close();
  stop();
  const restarted = start();
  assert.equal(restarted.serverId, endpoint.serverId);
  assert.notEqual(restarted.pid, endpoint.pid);
  assertStored(archived);
  assert.deepEqual(terminalIds(), []);
  const fresh = await connect(restarted);
  await page.goto(workspaceUrl(restarted));
  await visible(page.getByTestId("workspace-header-menu-trigger")).first().click();
  await page.getByTestId("workspace-header-archived-agents").click();
  for (const id of archived)
    await expect(page.getByTestId("archived-agents-menu-agent-" + id)).toBeVisible();
  await expect(page.getByTestId("archived-agents-menu-agent-" + keep)).toHaveCount(0);
  await fresh.close();

  assert.deepEqual(pageErrors, []);
  console.log("PASS: Chromium cancelled a mixed close, then archived two agents and closed one terminal in a single request; the archive survived restart.");
} catch (error) {
  console.error("Phase:", phase, {
    supported, requests: sent.map(({ type }) => type), replies: replies.map(({ type }) => type),
    pageErrors,
  });
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) stop();
    } finally {
      try {
        stopFixtureWorker();
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    }
  }
}
