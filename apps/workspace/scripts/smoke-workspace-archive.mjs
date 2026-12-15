import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const bin = resolve(process.argv[2]);
const www = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url)),
);
assert.ok(
  existsSync(join(www, "index.html")),
  "Build the production workspace web app first",
);
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url,
);
const { chromium, expect } = require("@playwright/test");
const fixture = fileURLToPath(
  new URL("./agent-archive-provider-fixture.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-workspace-archive-"));
const home = join(root, "host");
const password = randomUUID();
const initial = "Retain the workspace archive transcript";
const follow = "Continue the unarchived conversation";
const workspaceName = "Orchard restoration";
const agentTitle = "Quartz needle";
const viewport = { width: 1680, height: 1000 };
mkdirSync(home, { mode: 0o700 });
writeFileSync(join(home, "pw"), password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "pw"),
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, home],
        models: [{ id: "fixture", label: "Fixture model", isDefault: true }],
        defaultModel: "fixture",
        probe: false,
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(bin, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 15_000,
    }),
  );
const endpoint = join(home, "runtime/endpoint.json");
const endpointInfo = () => JSON.parse(readFileSync(endpoint, "utf8"));
const nativeLog = () => {
  const path = join(home, "archive-fixture.jsonl");
  return existsSync(path)
    ? readFileSync(path, "utf8").trim().split("\n").map(JSON.parse)
    : [];
};
const errors = [];
const sent = [];
const received = [];
const composer = (page) =>
  page.getByRole("textbox", { name: "Message agent..." }).first();
let browser,
  page,
  started = false;

function start() {
  const server = cli("daemon", "start", "--web", www);
  started = true;
  return { ...server, listen: endpointInfo().listen };
}

async function stop() {
  if (!started) return;
  cli("daemon", "stop");
  await expect.poll(() => existsSync(endpoint)).toBe(false);
  started = false;
}

function createWorkspace(name) {
  const path = join(root, name);
  mkdirSync(path);
  return cli("workspace", "create", path, "--name", name);
}

async function connect(listen) {
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  const context = await browser.newContext({
    viewport,
    locale: "en-US",
    serviceWorkers: "block",
  });
  page = await context.newPage();
  page.setDefaultTimeout(12_000);
  const base = "http://" + listen;
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort(),
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + listen + "/ws"
      ? route.connectToServer()
      : route.close(),
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, capture] of [
      ["framesent", sent],
      ["framereceived", received],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) capture.push(message);
        }
      });
    }
  });
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  return context;
}

async function reopen(sidebarRow, agentId) {
  await sidebarRow.click();
  await page
    .getByTestId("workspace-tab-agent_" + agentId)
    .filter({ visible: true })
    .first()
    .click();
  await expect(
    page.getByText("Fixture received: " + initial, { exact: true }),
  ).toBeVisible();
  await expect(composer(page)).toBeEditable();
}

try {
  const firstHost = start();
  const anchor = createWorkspace("Active anchor");
  const workspace = createWorkspace(workspaceName);
  const decoy = createWorkspace("Unrelated archive");
  const agent = cli(
    "run",
    "--workspace",
    workspace.id,
    "--title",
    agentTitle,
    initial,
  );
  assert.equal(agent.status, "idle");
  assert.equal(agent.sessionId, "archive-fixture-thread");
  assert.equal(cli("workspace", "archive", workspace.id).archived, true);
  assert.equal(cli("workspace", "archive", decoy.id).archived, true);
  assert.ok(!cli("workspace", "list").some((item) => item.id === workspace.id));

  browser = await chromium.launch({ channel: "chrome", headless: true });
  const profile = await connect(firstHost.listen);
  const key = `${firstHost.serverId}:${workspace.id}`;
  const sidebar = (id) =>
    page
      .getByTestId(`sidebar-workspace-row-${firstHost.serverId}:${id}`)
      .filter({ visible: true });
  await expect(sidebar(anchor.id)).toBeVisible();
  await expect(sidebar(workspace.id)).toHaveCount(0);

  await page.getByTestId("sidebar-archived").filter({ visible: true }).click();
  const panel = page.getByTestId("command-center-panel");
  const archiveRow = panel.getByTestId("command-center-workspace-" + key);
  const decoyRow = panel.getByTestId(
    `command-center-workspace-${firstHost.serverId}:${decoy.id}`,
  );
  await expect(archiveRow).toBeVisible();
  await expect(decoyRow).toBeVisible();
  assert.ok(
    received.some(
      (message) =>
        message.type === "workspace.archive.sync.response" &&
        message.payload?.snapshot?.items.some(
          ({ value }) =>
            value.workspaceId === workspace.id &&
            value.agents.some(
              (item) => item.id === agent.id && item.title === agentTitle,
            ),
        ),
    ),
  );
  await panel.getByTestId("command-center-input").fill(agentTitle);
  await expect(archiveRow).toContainText(workspaceName);
  await expect(decoyRow).toHaveCount(0);
  const beforeRestore = sent.length;
  const beforeReply = received.length;
  await panel.getByTestId("command-center-unarchive-" + key).click();
  const restore = () =>
    sent
      .slice(beforeRestore)
      .find((message) => message.type === "workspace.recovery.restore.request");
  await expect.poll(() => restore()?.workspaceId).toBe(workspace.id);
  const reply = () =>
    received
      .slice(beforeReply)
      .find((message) => message.payload?.requestId === restore().requestId);
  await expect
    .poll(() => reply()?.type)
    .toBe("workspace.recovery.restore.response");
  assert.equal(reply().payload.accepted, true, JSON.stringify(reply()));
  assert.equal(reply().payload.error, null);
  await expect(archiveRow).toHaveCount(0);
  await expect(panel).toBeVisible();
  await expect(sidebar(workspace.id)).toBeVisible();
  assert.equal(cli("workspace", "inspect", workspace.id).archived, false);
  assert.equal(cli("workspace", "inspect", decoy.id).archived, true);
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await reopen(sidebar(workspace.id), agent.id);
  assert.equal(
    nativeLog().filter((event) => event.method === "turn/start").length,
    1,
  );
  await profile.close();

  await stop();
  const restoredHost = start();
  assert.equal(restoredHost.serverId, firstHost.serverId);
  const freshProfile = await connect(restoredHost.listen);
  await expect(sidebar(workspace.id)).toBeVisible();
  await expect(sidebar(decoy.id)).toHaveCount(0);
  await reopen(sidebar(workspace.id), agent.id);
  await composer(page).fill(follow);
  await composer(page).press("Enter");
  await expect(
    page.getByText("Fixture received: " + follow, { exact: true }),
  ).toBeVisible();
  cli("wait", agent.id);
  assert.deepEqual(
    cli("logs", agent.id)
      .filter((event) => event.kind === "user_message")
      .map((event) => event.data.text),
    [initial, follow],
  );
  assert.equal(cli("agent", "inspect", agent.id).sessionId, agent.sessionId);
  const native = nativeLog();
  assert.equal(
    native.filter((event) => event.method === "thread/start").length,
    1,
  );
  assert.ok(
    native.some(
      (event) =>
        event.method === "thread/resume" && event.thread === agent.sessionId,
    ),
  );
  assert.deepEqual(
    native
      .filter((event) => event.method === "turn/start")
      .map((event) => event.prompt),
    [initial, follow],
  );
  assert.deepEqual(errors, []);
  await freshProfile.close();
  console.log(
    "PASS: Chromium found a CLI-archived workspace by agent title, unarchived it, and continued the same conversation after restart in a fresh profile.",
  );
} catch (error) {
  const relevant = (message) =>
    /archiv|recovery|fetch_workspaces|fetch_agents|agent_update|workspace_update/.test(
      message.type,
    );
  console.error("Requests:", sent.filter(relevant).slice(-25));
  console.error(
    "Responses:",
    JSON.stringify(
      received
        .filter((message) => relevant(message) || /error/.test(message.type))
        .slice(-25),
    ).slice(0, 12000),
  );
  if (page && !page.isClosed()) {
    console.error(
      "Page:",
      (
        await page
          .locator("body")
          .innerText({ timeout: 2000 })
          .catch(() => "")
      ).slice(0, 3000),
    );
  }
  const daemonLog = join(home, "logs/daemon.log");
  if (existsSync(daemonLog))
    console.error(readFileSync(daemonLog, "utf8").slice(-5000));
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    await stop();
    rmSync(root, { recursive: true, force: true });
  }
}
