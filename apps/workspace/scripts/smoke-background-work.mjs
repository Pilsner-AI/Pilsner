// Exercise the heartbeat track as a password reader of a real local Rust daemon.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-browser-heartbeat-"));
const home = join(root, "home");
const checkout = join(root, "Heartbeat Orchard");
const endpoint = join(home, "runtime/endpoint.json");
const password = randomUUID();
const name = "Orchard heartbeat fixture";
const privatePrompt = "private-heartbeat-fixture-" + randomUUID();
const env = {
  PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, timeout: 30000, env, encoding: "utf8",
}));
const pageErrors = [];
const externalOrigins = new Set();
const authKinds = new Set();
const promptExposures = new Set();
const subscriptions = [];
const inventories = [];
const workspaceUpdates = [];
let workspaceSnapshots = 0;
const scheduleTargets = new Map();
const scheduleRequests = new Map();
const managementResponses = new Set();
let managingSchedules = false;
let heartbeatId;
let agentId;
const errors = [];
let browser;
let page;
let phase = "starting disposable daemon";

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout);
  writeFileSync(join(home, "password"), password, { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "password"),
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const { listen, serverId } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const port = listen.split(":").at(-1);
  const origin = "http://" + listen;
  const { id: workspaceId } = cli("workspace", "create", checkout);
  ({ id: agentId } = cli("rpc", "agent.create", JSON.stringify({
    workspaceId, provider: "codex", title: "Heartbeat fixture agent",
  })));
  const runDate = new Date(Date.now() + 30 * 86400000);
  const heartbeatOwner = { workspaceId, callerAgentId: agentId };
  const heartbeat = () => cli("rpc", "schedule.tools.create-heartbeat", JSON.stringify({
    ...heartbeatOwner, name, prompt: privatePrompt, timezone: "UTC",
    cron: [runDate.getUTCMinutes(), runDate.getUTCHours(), runDate.getUTCDate(),
      runDate.getUTCMonth() + 1, "*"].join(" "),
  }));

  phase = "connecting Chromium as a password reader";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  page = await browser.newPage({ viewport: { width: 1440, height: 900 }, locale: "en-US" });
  page.setDefaultTimeout(15000);
  page.on("pageerror", error => pageErrors.push(error.message));
  await page.route("**/*", route => {
    if (new URL(route.request().url()).origin === origin) return route.continue();
    externalOrigins.add(new URL(route.request().url()).origin);
    return route.abort();
  });
  await page.routeWebSocket("**", socket => {
    const { hostname, port: targetPort, pathname } = new URL(socket.url());
    if (["127.0.0.1", "localhost"].includes(hostname)) {
      if (targetPort === port && pathname === "/ws") return socket.connectToServer();
    } else {
      externalOrigins.add(new URL(socket.url()).origin);
    }
    return socket.close();
  });
  page.on("websocket", socket => {
    socket.on("framesent", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const frame = JSON.parse(payload);
      if (frame.type === "hello") authKinds.add(frame.auth?.kind ?? "none");
      if (frame.message?.type === "schedule/list") {
        scheduleRequests.set(frame.message.requestId, {
          management: managingSchedules,
          metadata: frame.message.pilsnerHeartbeatSummaries === true,
        });
      }
      if (frame.message?.type === "session.events.set_subscription.request") {
        subscriptions.push(frame.message);
      }
    });
    socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const frame = JSON.parse(payload);
      const message = frame.message;
      if (message?.type === "fetch_workspaces_response") workspaceSnapshots++;
      if (message?.type === "workspace_update" && message.payload.workspace?.id === workspaceId) {
        workspaceUpdates.push(message.payload.workspace.heartbeatCount);
      }
      const scheduleRequest = message?.type === "schedule/list/response"
        ? scheduleRequests.get(message.payload.requestId) : undefined;
      if (payload.includes(privatePrompt)) {
        if (scheduleRequest?.management && !scheduleRequest.metadata) {
          managementResponses.add(message.payload.requestId);
        } else {
          promptExposures.add(message?.type ?? frame.type);
        }
      }
      if (message?.type === "schedule/list/response") {
        for (const schedule of message.payload.schedules) scheduleTargets.set(schedule.id, schedule.target);
      }
      if (["agent.background_work.list.response", "agent.background_work.update"].includes(message?.type) &&
        message.payload.agentId === agentId) inventories.push(message);
    });
  });
  await page.goto(origin);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(port);
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  const sidebar = page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Heartbeat Orchard", visible: true }).first();
  await sidebar.waitFor();
  const agentUrl = `${origin}/h/${serverId}/agent/${agentId}`;
  await page.goto(agentUrl);
  const agent = page.getByText("Heartbeat fixture agent", { exact: true }).filter({ visible: true }).first();
  await agent.waitFor();
  assert.ok(authKinds.has("password"), "Expected direct password authentication");
  assert.ok(!authKinds.has("localCredential"), "The Chromium session must not have the CLI's grant");

  const pill = page.getByTestId("agent-heartbeats").filter({ visible: true }).first();
  const show = async row => {
    await pill.waitFor({ timeout: 6000 });
    if ((await pill.getAttribute("aria-expanded")) !== "true") await pill.click();
    await row.waitFor();
    assert.ok((await row.innerText()).includes(name));
  };
  const check = (condition, problem) => { if (!condition) errors.push(problem); };
  const counts = () => page.locator('[data-testid^="sidebar-workspace-heartbeat-count-"]')
    .filter({ visible: true });
  assert.equal(await pill.count(), 0);

  phase = "adding the heartbeat from the local owner CLI";
  const job = heartbeat();
  assert.equal(job.status, "active");
  heartbeatId = job.id;
  const row = page.getByTestId(`agent-heartbeat-${job.id}`).filter({ visible: true }).first();
  try {
    await show(row);
    console.log("PASS: heartbeat becomes visible without reloading");
  } catch {
    errors.push("The heartbeat track did not update live after CLI creation");
    await page.reload();
    await show(row);
  }
  await counts().first().waitFor({ timeout: 6000 });
  assert.match(await counts().first().getAttribute("aria-label") ?? "", /\b1\b/);
  check(!(await page.locator("body").innerText()).includes(privatePrompt),
    "Private heartbeat prompt is visible in the agent view");
  const stopControl = page.getByRole("button", { name: /Stop.*Orchard heartbeat fixture/i })
    .filter({ visible: true });
  check(await stopControl.count() === 0, "Password reader is shown a background-work Stop control");
  await page.reload();
  await show(row);
  console.log("PASS: heartbeat track survives reload");

  phase = "opening schedule management deliberately";
  managingSchedules = true;
  await page.getByTestId("agent-heartbeats-manage").filter({ visible: true }).first().click();
  await page.getByTestId("schedules-list").filter({ visible: true }).first().waitFor();
  for (let attempt = 0; attempt < 100 && managementResponses.size === 0; attempt++) {
    await delay(50);
  }
  check(managementResponses.size > 0, "Deliberate schedule management did not receive the full schedule");
  managingSchedules = false;
  await page.goto(agentUrl);
  await show(row);

  await counts().first().waitFor({ timeout: 6000 });
  const beforeRemoval = workspaceUpdates.length;
  phase = "removing the heartbeat from the local owner CLI";
  assert.deepEqual(cli("rpc", "schedule.tools.delete-heartbeat", JSON.stringify({
    ...heartbeatOwner, scheduleId: job.id,
  })), { success: true });
  try {
    await pill.waitFor({ state: "hidden", timeout: 6000 });
    console.log("PASS: heartbeat disappears without reloading");
  } catch {
    errors.push("The heartbeat track did not update live after CLI deletion");
  }
  // The sidebar directory and the agent track subscribe independently.
  await counts().first().waitFor({ state: "hidden", timeout: 6000 });
  assert.ok(workspaceUpdates.slice(beforeRemoval).includes(0), "Missing live zero-count workspace update");
  phase = "checking the synchronized sidebar after reload";
  const beforeReload = workspaceSnapshots;
  await page.reload();
  await agent.waitFor();
  for (let attempt = 0; attempt < 120 && workspaceSnapshots === beforeReload; attempt++) {
    await delay(50);
  }
  assert.ok(workspaceSnapshots > beforeReload, "Missing workspace synchronization after reload");
  await sidebar.waitFor();
  await pill.waitFor({ state: "hidden" });
  assert.equal(await row.count(), 0);
  await counts().first().waitFor({ state: "hidden", timeout: 6000 });
  assert.equal(await counts().count(), 0);
  assert.deepEqual(pageErrors, []);
  assert.deepEqual([...externalOrigins], []);
  const automaticRequests = [...scheduleRequests.values()].filter(value => !value.management);
  check(automaticRequests.length > 0 && automaticRequests.every(value => value.metadata),
    "The agent view did not use dedicated metadata-only heartbeat list requests");
  check(promptExposures.size === 0,
    "Private heartbeat prompt reached the password client in " + [...promptExposures].join(", "));
  const entry = inventories.flatMap(message => message.payload.items)
    .find(item => item.id === "heartbeat:" + job.id);
  check(subscriptions.some(message => message.events.includes("agent.background_work.update")),
    "Chromium did not subscribe to background work updates");
  check(Boolean(entry), "Chromium did not receive the heartbeat background-work inventory");
  if (entry) check(!entry.stopToken && entry.canStop !== true,
    "Password reader received a stop token or stop permission");
  if (errors.length) throw new Error(errors.join("; "));
  console.log("PASS: Chromium shows and removes a named heartbeat without exposing prompts or a background-work stop control");
} catch (error) {
  console.error("Heartbeat browser diagnostics:", {
    phase, agentId, workspaceSnapshots, workspaceUpdates, heartbeatTarget: scheduleTargets.get(heartbeatId),
    promptExposureTypes: [...promptExposures], inventoryFrames: inventories.length,
    scheduleRequests: [...scheduleRequests.values()], errors,
  });
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpoint)) cli("daemon", "stop");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
