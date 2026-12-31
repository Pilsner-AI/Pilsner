// Qualify live Swarm handoffs in Chromium with two authenticated clients.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { DaemonClient } from "@getpaseo/client";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the isolated Pilsner daemon binary");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace app");
const root = mkdtempSync(join(tmpdir(), "pilsner-graph-browser-"));
const home = join(root, "home");
const endpointFile = join(home, "runtime/endpoint.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const environment = {
  PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8",
  GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null", TOKIO_WORKER_THREADS: "2",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, env: environment, encoding: "utf8", timeout: 30000,
}));
const types = ["workspace.agent_graph.subscribe.request", "subscription.release.request"];
const updates = ["workspace.agent_graph.update", "workspace.agent_graph.subscribe.response"];

let browser;
let writer;
let phase = "launching the isolated host";
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map((id) => [id, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const base = "http://" + endpoint.listen;
  const wsUrl = "ws://" + endpoint.listen + "/ws";
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  writer = new DaemonClient({
    url: wsUrl, clientId: randomUUID(), clientType: "cli", localCredential: () => credential,
  });
  await writer.connect();
  assert.equal(writer.getLastServerInfoMessage()?.features?.workspaceAgentGraphLive, true);

  async function fixture(name) {
    const directory = join(root, name);
    mkdirSync(directory);
    const { id: workspaceId } = cli("workspace", "create", directory);
    const { id: agentId } = cli("rpc", "agent.create", JSON.stringify({
      workspaceId, provider: "mock", title: name,
    }));
    assert.ok(workspaceId && agentId);
    return { workspaceId, agentId };
  }

  async function send(scope, body) {
    const id = "graph_" + randomUUID();
    const result = await writer.sendAgentGraphMessage({
      id, workspaceId: scope.workspaceId, senderId: "local-owner", recipientId: scope.agentId,
      body, idempotencyKey: id, createdAt: new Date().toISOString(),
      ...(scope.runId ? { runId: scope.runId } : {}),
    });
    assert.equal(result.accepted, true);
    assert.equal(result.message.id, id);
    return id;
  }

  browser = await chromium.launch({ channel: "chrome", headless: true });
  for (const [label, viewport] of [
    ["desktop", { width: 1440, height: 900 }],
    ["compact", { width: 390, height: 844 }],
  ]) {
    phase = label + ": preparing two workspaces";
    const first = await fixture(label + "-graph-first");
    const other = await fixture(label + "-graph-other");
    const firstBody = label + " first authenticated handoff";
    const offlineBody = label + " handoff saved offline";
    const otherBody = label + " out-of-scope handoff";
    const context = await browser.newContext({ viewport, locale: "en-US", serviceWorkers: "block" });
    try {
      const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
      page.setDefaultTimeout(15000);
      let online = true;
      const sockets = [];
      const sent = [];
      const received = [];
      const errors = [];
      page.on("pageerror", (error) => errors.push(error.name));
      await page.routeWebSocket(wsUrl, (route) => {
        if (!online) return route.close();
        sockets.push(route);
        return route.connectToServer();
      });
      page.on("websocket", (ws) => {
        ws.on("framesent", ({ payload }) => {
          if (typeof payload !== "string" || !payload.startsWith("{")) return;
          const { message } = JSON.parse(payload);
          if (types.includes(message?.type)) sent.push(message);
        });
        ws.on("framereceived", ({ payload }) => {
          if (typeof payload !== "string" || !payload.startsWith("{")) return;
          const { message } = JSON.parse(payload);
          if (updates.includes(message?.type)) received.push(message);
        });
      });
      const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const text = (body) => panel.getByText(body, { exact: true });
      const subscribeRequests = (workspace) => sent.filter((entry) =>
        entry.type === types[0] && entry.workspaceId === workspace.workspaceId);
      const open = async (workspace) => {
        await page.goto(base);
        const row = page.getByTestId("sidebar-workspace-row-" + endpoint.serverId + ":" + workspace.workspaceId);
        const skip = page.getByText("Skip setup", { exact: true });
        const showSidebar = page.getByRole("button", { name: "Open menu", exact: true });
        await expect.poll(async () =>
          await row.isVisible() || await skip.isVisible() || await showSidebar.isVisible(),
        ).toBe(true);
        if (await skip.isVisible()) await skip.click();
        if (!(await row.isVisible()) && await showSidebar.isVisible()) await showSidebar.click();
        await row.click();
        const workspaceDeck = page.getByTestId("workspace-deck-entry-" + endpoint.serverId + ":" + workspace.workspaceId);
        const menu = workspaceDeck.getByTestId("workspace-header-menu-trigger").filter({ visible: true });
        await menu.click();
        await page.getByTestId("workspace-header-swarms").click();
        await expect(panel).toBeVisible();
        await panel.getByText("Create visual DAG", { exact: true }).click();
        await expect(text("Live handoffs")).toBeVisible();
      };

      phase = label + ": receiving and filtering live handoffs";
      await open(first);
      assert.ok(ticketCount() > 0, "The browser must use its own authenticated socket");
      const before = received.length;
      const foreign = await send(other, otherBody);
      const live = await send(first, firstBody);
      await expect(text(firstBody)).toBeVisible();
      await expect(text(otherBody)).toHaveCount(0);
      const last = received.find((entry) => entry.type === updates[0] && entry.payload.message.id === live);
      assert.match(last?.payload.cursor ?? "", /^g1:[1-9]\d*$/);
      assert.ok(!received.slice(before).some((entry) => entry.payload.message?.id === foreign));
      const priorSubscriptions = subscribeRequests(first).length;

      phase = label + ": reconnecting and replaying the cursor";
      online = false;
      await sockets.at(-1).close({ code: 1012, reason: "Fixture disconnected" });
      await expect(text("Handoffs disconnected")).toBeVisible();
      await expect(text(firstBody)).toHaveCount(0);
      await send(first, offlineBody);
      online = true;
      await expect(text(offlineBody)).toBeVisible({ timeout: 25000 });
      await expect(text(firstBody)).toHaveCount(1);
      assert.equal(subscribeRequests(first).length, priorSubscriptions + 1);
      assert.equal(subscribeRequests(first).at(-1).after, last.payload.cursor);

      phase = label + ": releasing the socket and switching workspace";
      const resumed = received.filter((entry) => entry.type === updates[1] &&
        entry.payload.workspaceId === first.workspaceId).at(-1);
      await panel.getByRole("button", { name: "Close swarm panel" }).click();
      await expect(panel).toHaveCount(0);
      await expect.poll(() => sent.some((entry) => entry.type === types[1] &&
        entry.subscriptionId === resumed?.payload.subscriptionId)).toBe(true);
      await open(other);
      await expect(text(otherBody)).toBeVisible();
      await expect(text(firstBody)).toHaveCount(0);
      await expect(text(offlineBody)).toHaveCount(0);
      assert.equal(subscribeRequests(other).at(-1).after, "");
      phase = label + ": switching from workspace-wide to one run";
      const { swarms } = await writer.listSwarms(other.workspaceId);
      assert.equal(swarms.length, 1);
      await text("Run").click();
      await expect.poll(() => subscribeRequests(other).at(-1)?.runId).toMatch(/^swarmrun_/);
      const { runs } = await writer.inspectSwarm(swarms[0].id);
      assert.equal(runs.length, 1);
      const runId = runs[0].id;
      assert.equal(subscribeRequests(other).at(-1).runId, runId);
      await send(other, label + " workspace-only handoff after run switch");
      const runBody = label + " scoped handoff";
      await send({ ...other, runId }, runBody);
      await expect(text(runBody)).toBeVisible();
      await expect(text(otherBody)).toHaveCount(0);
      await expect(text(label + " workspace-only handoff after run switch")).toHaveCount(0);
      assert.deepEqual(errors, []);
      console.log("PASS " + label + ": live handoffs, workspace and run isolation, cursor resume and release");
    } finally {
      await context.close();
    }
  }
} catch (error) {
  console.error("Agent graph fixture failed during " + phase);
  throw error;
} finally {
  try {
    await writer?.close();
    await browser?.close();
    if (existsSync(endpointFile)) cli("daemon", "stop");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
