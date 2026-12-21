// Verify that the production settings page reconnects to its restarted local daemon.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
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
const root = mkdtempSync(join(tmpdir(), "pilsner-daemon-restart-ui-"));
const home = join(root, "host");
const endpointFile = join(home, "runtime/endpoint.json");
const workerFile = join(home, "runtime/worker.json");
const snapshot = () => {
  try {
    return JSON.parse(readFileSync(endpointFile, "utf8"));
  } catch (error) {
    if (error.code === "ENOENT") return null;
    throw error;
  }
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 65_000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8",
    SHELL: "/bin/sh", ENV: "/dev/null", TOKIO_WORKER_THREADS: "2" },
}));

function stopFixtureWorker() {
  if (process.platform !== "linux" || !existsSync(workerFile)) return;
  try {
    // A preserving restart can leave this fixture worker running even after daemon stop.
    const { pid } = JSON.parse(readFileSync(workerFile, "utf8"));
    if (Number.isSafeInteger(pid) && pid > 0 &&
        readFileSync("/proc/" + pid + "/cmdline", "utf8").split("\0").includes(workerFile)) {
      process.kill(pid, "SIGTERM");
    }
  } catch (error) {
    if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
  }
}

let browser;
let replacingPid;
let phase = "starting fixture";
const requests = [];
const acknowledgements = [];
const observedPids = [];
const pageErrors = [];
const statusRequests = [];
const statusErrors = [];
let settingsReportedMissingStatus = false;
let settingsReportedFailure = false;
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    idleRuntimeCleanup: true,
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const project = join(root, "fixture-workspace");
  mkdirSync(project);
  const { id: workspaceId } = cli("workspace", "create", project);
  const terminal = cli("terminal", "create", "--workspace", workspaceId, "--name", "Restart fixture shell");
  const terminalIds = () => cli("terminal", "ls", "--workspace", workspaceId).map(row => row.id);
  assert.deepEqual(terminalIds(), [terminal.id]);
  assert.ok(existsSync(workerFile), "The fixture shell must have a running terminal worker");
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const origin = "http://" + endpoint.listen;
  const route = origin + "/settings/hosts/" + endpoint.serverId + "/daemon";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const owner = await desktopOwner(context, endpoint, () => snapshot() ?? {}, cli);
  const { page } = owner;
  const ticketedSockets = [];
  const servers = [];
  const socketUrls = [];
  page.setDefaultTimeout(15_000);
  page.on("pageerror", error => pageErrors.push(error.name));
  page.on("console", message => {
    if (message.type() === "error" && message.text().includes("[HostPage] Daemon restart failed")) {
      settingsReportedFailure = true;
      settingsReportedMissingStatus ||= message.text().includes("Update the host to read daemon status.");
    }
  });
  page.on("websocket", socket => {
    const slot = socketUrls.push(socket.url()) - 1;
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { type, auth, clientId, message } = JSON.parse(payload);
      if (type === "hello" && auth?.kind === "localCredential") ticketedSockets.push({ slot, clientId });
      if (message?.type === "restart_server_request") requests.push({ slot, message });
      if (message?.type === "daemon.get_status.request") statusRequests.push(slot);
    });
    socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const { message } = JSON.parse(payload);
      if (message?.type === "daemon.get_status.response")
        observedPids.push({ slot, pid: message.payload.pid });
      if (message?.type === "rpc_error" && message.payload?.requestType === "daemon.get_status.request")
        statusErrors.push(message.payload.code);
      if (message?.type === "status" && message.payload?.status === "server_info")
        servers.push({ slot, id: message.payload.serverId, supported: message.payload.features?.pilsnerRestartKeepTerminals,
          statusSupported: message.payload.features?.daemonStatusRpc,
          terminalsSurviveRestart: message.payload.features?.terminalsSurviveRestart });
      if (message?.type === "status" && message.payload?.status === "restart_requested")
        acknowledgements.push({ slot, payload: message.payload });
    });
  });

  phase = "connecting to the original daemon settings";
  await page.goto(route);
  const field = id => page.getByTestId("host-page-" + id).filter({ visible: true }).first();
  const restart = field("restart-button");
  const closeTerminals = field("restart-close-terminals-button");
  const toggle = field("idle-runtime-cleanup-switch");
  await expect(restart).toBeEnabled({ timeout: 20_000 });
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await expect(closeTerminals).toHaveText("Restart and close terminals");
  await expect(closeTerminals).toBeEnabled();
  await expect.poll(() => servers.some(({ id, supported }) =>
    id === endpoint.serverId && supported === true)).toBe(true);
  assert.ok(servers.some(({ id, statusSupported }) => id === endpoint.serverId && statusSupported === true),
    "The host advertises restart but not daemonStatusRpc, which settings needs to verify the replacement PID");
  assert.ok(servers.some(({ id, terminalsSurviveRestart }) =>
    id === endpoint.serverId && terminalsSurviveRestart === true),
  "The supervised owner session must advertise terminal-preserving restart");
  assert.ok(owner.ticketCount() > 0);
  const documentId = randomUUID();
  await page.evaluate(value => { globalThis.pilsnerRestartSmokeDocument = value; }, documentId);

  async function choose(button, accept, killTerminals = false) {
    const confirmation = page.waitForEvent("dialog").then(async dialog => {
      const detail = [dialog.type(), dialog.message()];
      if (accept) await dialog.accept();
      else await dialog.dismiss();
      return detail;
    });
    const [detail] = await Promise.all([confirmation, button.click()]);
    assert.equal(detail[0], "confirm");
    assert.match(detail[1], /restart/i);
    if (killTerminals) assert.match(detail[1], /close every terminal/i);
  }

  phase = "cancelling both restart choices";
  await choose(restart, false);
  await choose(closeTerminals, false, true);
  await expect(restart).toHaveText("Restart");
  await expect(restart).toBeEnabled();
  await expect(closeTerminals).toBeEnabled();
  assert.equal(requests.length, 0);
  assert.equal(snapshot().pid, endpoint.pid);
  assert.deepEqual(terminalIds(), [terminal.id]);

  async function confirmRestart(button, before, killTerminals) {
    const index = requests.length;
    const ticketsBefore = owner.ticketCount();
    replacingPid = before.pid;
    await choose(button, true, killTerminals);
    await expect.poll(() => requests.length).toBe(index + 1);
    const { slot, message: request } = requests[index];
    const originalSocket = ticketedSockets.find(socket => socket.slot === slot);
    assert.ok(originalSocket && request.requestId);
    assert.equal(request.killTerminals, killTerminals ? true : undefined);
    assert.equal(request.reason, "settings_daemon_restart_" + endpoint.serverId);
    await expect.poll(() => acknowledgements.length).toBe(index + 1);
    assert.deepEqual(acknowledgements[index], {
      slot, payload: {
        status: "restart_requested", clientId: originalSocket.clientId,
        requestId: request.requestId, reason: request.reason,
      },
    });
    await expect.poll(() => {
      const current = snapshot();
      return !!current && current.pid > 0 && current.pid !== before.pid;
    }, { timeout: 50_000 }).toBe(true);
    const replacement = snapshot();
    assert.equal(replacement.listen, endpoint.listen);
    assert.equal(replacement.serverId, endpoint.serverId);
    assert.notEqual(replacement.pid, before.pid);
    replacingPid = undefined;
    await expect.poll(() => owner.ticketCount(), { timeout: 50_000 }).toBeGreaterThan(ticketsBefore);
    await expect.poll(() => observedPids.some(row => row.slot !== slot && row.pid === replacement.pid),
      { timeout: 50_000 }).toBe(true);
    const observed = observedPids.find(row => row.slot !== slot && row.pid === replacement.pid);
    assert.ok(ticketedSockets.some(socket => socket.slot === observed.slot));
    assert.ok(servers.some(server => server.slot === observed.slot && server.id === endpoint.serverId));
    assert.ok(socketUrls.every(url => url === "ws://" + endpoint.listen + "/ws"));
    assert.ok(observedPids.some(row => row.slot === slot && row.pid === before.pid));
    await expect(page).toHaveURL(route);
    assert.equal(await page.evaluate(() => globalThis.pilsnerRestartSmokeDocument), documentId);
    await expect(toggle).toHaveAttribute("aria-checked", "true");
    await expect(restart).toHaveText("Restart");
    await expect(restart).toBeEnabled();
    await expect(closeTerminals).toBeEnabled();
    await expect(field("restart-error")).toHaveCount(0);
    assert.equal(settingsReportedFailure, false);
    assert.deepEqual(pageErrors, []);
    return replacement;
  }

  phase = "restarting in place and preserving the workspace shell";
  const first = await confirmRestart(restart, endpoint, false);
  assert.deepEqual(terminalIds(), [terminal.id]);

  phase = "confirming a restart that closes the workspace shell";
  const second = await confirmRestart(closeTerminals, first, true);
  assert.notEqual(second.pid, endpoint.pid);
  assert.deepEqual(terminalIds(), []);
  assert.equal(requests.length, 2);
  console.log("PASS: Chromium cancelled both restart choices, preserved the shell on restart, and closed it on explicit restart, reauthenticating in place both times.");
} catch (error) {
  console.error("Phase:", phase, { requests: requests.length, acknowledgements: acknowledgements.length,
    observedPids, pageErrors, statusRequests, statusErrors, settingsReportedFailure, settingsReportedMissingStatus });
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (replacingPid !== undefined) {
        const deadline = Date.now() + 20_000;
        while (Date.now() < deadline) {
          const current = snapshot();
          if (current && current.pid !== replacingPid) break;
          await delay(100);
        }
      }
      if (existsSync(endpointFile)) cli("daemon", "stop", "--timeout", "55");
    } finally {
      try {
        stopFixtureWorker();
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    }
  }
}
