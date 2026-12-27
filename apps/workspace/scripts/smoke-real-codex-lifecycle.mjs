// Chromium and the real Codex app-server, with a deterministic local model only.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
assert.ok(process.argv[2] && process.argv[3], "Pass the built Pilsner and a disposable Codex binary");
const binary = resolve(process.argv[2]);
const codex = resolve(process.argv[3]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the workspace web app first");
const fixtures = fileURLToPath(new URL("../../../tests/", import.meta.url));
const root = mkdtempSync(join(tmpdir(), "pilsner-real-codex-"));
const home = join(root, "host");
const checkout = join(root, "Codex lifecycle fixture");
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const options = { cwd: root, encoding: "utf8", env, timeout: 65_000 };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], options));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const nativeFile = "native Codex file write\n";
const prompt = (marker) => marker === "CODEX_FIXTURE_DISCARD"
  ? `Write "native Codex file write" plus a newline to tracked.txt, then reply with exactly ${marker}.`
  : `Reply with exactly ${marker} and nothing else.`;
const keep = "CODEX_FIXTURE_KEEP";
const discard = "CODEX_FIXTURE_DISCARD";
const stale = "CODEX_FIXTURE_STALE";
const follow = "CODEX_FIXTURE_FOLLOW";
const after = "CODEX_FIXTURE_AFTER_ARCHIVE";
const worktreeInitial = "CODEX_FIXTURE_WORKTREE_INITIAL";
const worktreeFollow = "CODEX_FIXTURE_WORKTREE_FOLLOW";
let model;
let browser;
let phase = "setup";

async function exercise() {
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout);
  model = spawn("/usr/bin/python3", ["-B", join(fixtures, "codex_loopback_model.py"), root], {
    cwd: root, env, stdio: ["ignore", "pipe", "inherit"],
  });
  const lines = createInterface({ input: model.stdout });
  const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
  assert.match(port, /^[1-9][0-9]{0,4}$/);
  const provider = JSON.parse(execFileSync("/usr/bin/python3", [
    "-B", join(fixtures, "codex_loopback_journey.py"), "--config", codex, root, `http://127.0.0.1:${port}`,
    "--native-write",
  ], { ...options, env: { ...env, PILSNER_OFFLINE: process.env.PILSNER_OFFLINE ?? "" } }));
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0", relayEnabled: false,
    providers: { codex: provider, ...Object.fromEntries(
      ["claude", "copilot", "omp", "opencode", "pi"].map(name => [name, { disabled: true, probe: false }])) },
  }), { mode: 0o600 });
  const git = (...args) => execFileSync("/usr/bin/git", ["-C", checkout, ...args], options).trim();
  git("init", "-q", "-b", "main");
  writeFileSync(join(checkout, "tracked.txt"), "original fixture bytes\n");
  git("add", "tracked.txt");
  git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Fixture");
  cli("daemon", "start", "--web", web);
  const snapshot = () => JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
  const endpoint = snapshot();
  const workspace = cli("workspace", "create", checkout);
  const info = (id) => rpc("agent.get", { id });
  const start = (workspaceId, marker, title) => cli("run", "--workspace", workspaceId,
    "--provider", "codex", "--model", "fixture-model", "--title", title, prompt(marker));
  const wait = (id) => assert.equal(cli("wait", id, "--timeout", "30s").status, "idle");
  const seeded = start(workspace.id, keep, "Real Codex rewind");
  assert.ok(seeded.sessionId);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const modelRequests = () => readFileSync(join(root, "requests.jsonl"), "utf8")
    .trim().split("\n").map(JSON.parse);
  const submitted = (marker) => modelRequests().filter(row => row.marker === marker).at(-1);
  async function fresh({ openWorkspace = true } = {}) {
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 }, locale: "en-US", serviceWorkers: "block",
    });
    const { page } = await desktopOwner(context, endpoint, snapshot, cli);
    await page.goto("http://" + endpoint.listen);
    if (openWorkspace) {
      const sidebar = page.getByTestId(`sidebar-workspace-row-${endpoint.serverId}:${workspace.id}`)
        .filter({ visible: true });
      await sidebar.click({ timeout: 30_000 });
      await page.waitForURL(address => address.pathname.includes(workspace.id));
    }
    return { page, context };
  }
  const url = (workspaceId, agentId) => `http://${endpoint.listen}/h/${endpoint.serverId}/workspace/${workspaceId}?open=${encodeURIComponent("agent:" + agentId)}`;
  const message = (page, marker) => page.getByTestId("assistant-message").getByText(marker, { exact: true });
  const composer = (page) => page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first();
  async function submit(page, id, marker) {
    await composer(page).fill(prompt(marker));
    await composer(page).press("Enter");
    await expect.poll(() => Boolean(submitted(marker)), { timeout: 60_000 }).toBe(true);
    wait(id);
    await expect(message(page, marker)).toBeVisible({ timeout: 30_000 });
  }

  phase = "rewind";
  let { page, context } = await fresh();
  await page.goto(url(workspace.id, seeded.id));
  await expect(message(page, keep)).toBeVisible({ timeout: 30_000 });
  assert.equal(readFileSync(join(checkout, "tracked.txt"), "utf8"), "original fixture bytes\n");
  await submit(page, seeded.id, discard);
  assert.ok(modelRequests().some(row => row.marker === discard && row.tool));
  assert.equal(submitted(discard)?.toolOutput, true);
  assert.equal(readFileSync(join(checkout, "tracked.txt"), "utf8"), nativeFile);
  await submit(page, seeded.id, stale);
  const retired = page.getByTestId("user-message").filter({ hasText: prompt(discard) });
  await retired.locator('[data-message-text="true"]').hover();
  await retired.getByTestId("rewind-menu-trigger").click();
  await expect(page.getByTestId("rewind-menu-files")).toHaveCount(0);
  await page.getByTestId("rewind-menu-conversation").click();
  await expect(message(page, discard)).toHaveCount(0, { timeout: 30_000 });
  await expect(message(page, stale)).toHaveCount(0);
  await expect(message(page, keep)).toHaveCount(1);
  assert.equal(readFileSync(join(checkout, "tracked.txt"), "utf8"), nativeFile);
  let reopenedSockets = 0;
  let documentNavigations = 0;
  const socketOpened = () => reopenedSockets++;
  const navigated = (frame) => { if (frame === page.mainFrame()) documentNavigations++; };
  page.on("websocket", socketOpened);
  page.on("framenavigated", navigated);
  await submit(page, seeded.id, follow);
  page.off("websocket", socketOpened);
  page.off("framenavigated", navigated);
  assert.equal(reopenedSockets, 0, "Follow-up did not render on the live socket");
  assert.equal(documentNavigations, 0, "Follow-up did not render in the same page");
  await expect(message(page, follow)).toHaveCount(1);
  assert.deepEqual(submitted(follow)?.turns, [keep, follow]);
  const nativeThread = info(seeded.id).sessionId;
  assert.ok(nativeThread);
  console.log("PASS: Chromium conversation rewind retired the native Codex suffix and kept the bytes written by its tool");

  phase = "agent archive";
  await composer(page).fill("/exit");
  await composer(page).press("Enter");
  await expect.poll(() => info(seeded.id).archived).toBe(true);
  const requestsAtArchive = modelRequests().length;
  await context.close();
  ({ page, context } = await fresh());
  let holdColdHistory = true;
  const coldHistory = [];
  let holdArchivedRead = false;
  let releaseArchivedRead;
  // Delay one real archived-agent read across unarchive to reproduce the lost tab.
  await page.routeWebSocket("ws://" + endpoint.listen + "/ws", socket => {
    const host = socket.connectToServer();
    host.onMessage(data => {
      if (typeof data === "string" && data.startsWith("{")) {
        const { message } = JSON.parse(data);
        if (holdColdHistory && message?.type === "fetch_agent_timeline_response" &&
            message.payload.agentId === seeded.id && message.payload.agent?.archivedAt) {
          coldHistory.push(() => socket.send(data));
          return;
        }
        if (holdArchivedRead && !releaseArchivedRead &&
            message?.type === "fetch_agent_response" && message.payload.agent?.id === seeded.id &&
            message.payload.agent.archivedAt) {
          releaseArchivedRead = () => socket.send(data);
          return;
        }
      }
      socket.send(data);
    });
  });
  const archiveWire = [];
  page.on("websocket", socket => {
    for (const direction of ["framesent", "framereceived"]) {
      socket.on(direction, ({ payload }) => {
        if (typeof payload !== "string" || !payload.startsWith("{")) return;
        const { message } = JSON.parse(payload);
        if (!message || !/archive|refresh_agent|fetch_agent|^status$/.test(message.type)) return;
        const data = message.payload ?? message;
        archiveWire.push({
          type: message.type, requestId: data.requestId, status: data.status,
          archivedAt: data.agent?.archivedAt, direction: data.direction,
          count: data.entries?.length,
          upserts: data.event?.upserts?.length, removals: data.event?.removals?.length,
        });
      });
    }
  });
  await page.goto(`http://${endpoint.listen}/h/${endpoint.serverId}/agent/${seeded.id}`);
  const callout = page.getByTestId("agent-archived-callout");
  const tab = page.getByTestId(`workspace-tab-agent_${seeded.id}`).filter({ visible: true });
  await expect(callout).toBeVisible({ timeout: 30_000 });
  await expect(tab).toBeVisible();
  await expect(composer(page)).toHaveCount(0);
  await expect(page.getByTestId("agent-load-error")).toHaveCount(0);
  await expect(page.getByTestId("agent-timeline-sync-error")).toHaveCount(0);
  await expect(page.getByTestId("user-message")).toHaveCount(0);
  await expect(page.getByTestId("assistant-message")).toHaveCount(0);
  holdColdHistory = false;
  for (const release of coldHistory) release();
  holdArchivedRead = true;
  await expect.poll(() => Boolean(releaseArchivedRead), { timeout: 10_000 }).toBe(true);
  await callout.getByRole("button", { name: "Unarchive", exact: true }).click();
  try {
    await expect(message(page, follow)).toBeVisible({ timeout: 30_000 });
    await expect(callout).toHaveCount(0);
    await expect(composer(page)).toBeEditable();
    assert.equal(info(seeded.id).archived, false);
    assert.equal(modelRequests().length, requestsAtArchive);
    releaseArchivedRead();
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await expect(tab).toBeVisible();
    await expect(message(page, keep)).toBeVisible();
    await expect(message(page, follow)).toBeVisible();
    await submit(page, seeded.id, after);
    await expect(tab).toBeVisible();
    await expect(callout).toHaveCount(0);
    await expect(page.getByTestId("agent-load-error")).toHaveCount(0);
    await expect(page.getByTestId("agent-timeline-sync-error")).toHaveCount(0);
  } catch (error) {
    console.error("Archive trace:", JSON.stringify({ url: page.url(), hostArchived: info(seeded.id).archived,
      tab: await tab.count(), wire: archiveWire.slice(-60) }));
    throw error;
  }
  assert.equal(modelRequests().length, requestsAtArchive + 1);
  assert.equal(info(seeded.id).sessionId, nativeThread);
  assert.deepEqual(submitted(after)?.turns, [keep, follow, after]);
  console.log("PASS: a cold Chromium profile unarchived and resumed the same native Codex thread");
  if (process.argv[4] === "--agent-archive-only") return;

  phase = "workspace archive";
  await context.close();
  const tree = cli("workspace", "create", "--path", checkout, "--isolation", "worktree",
    "--new-branch", "fixture-codex-worktree", "--base", "main");
  assert.ok(tree.workspaceId && tree.cwd !== checkout);
  const branch = start(tree.workspaceId, worktreeInitial, "Archived Codex worktree");
  assert.ok(branch.sessionId);
  wait(branch.id);
  cli("workspace", "archive", tree.workspaceId);
  assert.ok(cli("workspace", "inspect", tree.workspaceId).archived);
  assert.ok(info(branch.id).archived && existsSync(tree.cwd));
  // Open the archive directly; the source workspace row can be grouped away.
  ({ page, context } = await fresh({ openWorkspace: false }));
  await page.getByTestId("sidebar-archived").filter({ visible: true }).click({ timeout: 30_000 });
  const key = endpoint.serverId + ":" + tree.workspaceId;
  const panel = page.getByTestId("command-center-panel");
  await expect(panel.getByTestId("command-center-workspace-" + key)).toBeVisible({ timeout: 30_000 });
  await panel.getByTestId("command-center-unarchive-" + key).click();
  await expect.poll(() => cli("workspace", "inspect", tree.workspaceId).archived,
    { timeout: 30_000 }).toBe(false);
  await page.goto(url(tree.workspaceId, branch.id));
  await expect(message(page, worktreeInitial)).toBeVisible({ timeout: 30_000 });
  if (info(branch.id).archived) {
    await callout.getByRole("button", { name: "Unarchive", exact: true }).click();
  }
  await page.reload();
  await expect(composer(page)).toBeEditable({ timeout: 30_000 });
  await expect(message(page, worktreeInitial)).toBeVisible();
  await submit(page, branch.id, worktreeFollow);
  assert.equal(info(branch.id).sessionId, branch.sessionId);
  assert.deepEqual(submitted(worktreeFollow)?.turns, [worktreeInitial, worktreeFollow]);
  console.log("PASS: a fresh browser restored the managed Git worktree and resumed its native Codex thread");
} catch (error) {
  console.error("Failed fixture phase:", phase);
  throw error;
} finally {
  await browser?.close();
  try {
    if (existsSync(join(home, "runtime/endpoint.json"))) cli("daemon", "stop", "--timeout", "55");
  } finally {
    if (model && model.exitCode === null && model.signalCode === null) {
      const exited = once(model, "exit");
      model.kill();
      await exited;
    }
    for (let i = 0; i < 3; i++) {
      try { rmSync(root, { recursive: true, force: true }); break; }
      catch (error) { if (i === 2) throw error; await delay(100); }
    }
  }
}
}

await exercise();
