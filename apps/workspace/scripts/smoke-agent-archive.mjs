import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { expect, chromium } from "@playwright/test";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const bin = resolve(process.argv[2]);
const www = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url))
);
assert.ok(
  existsSync(join(www, "index.html")),
  "Build the production workspace web app first"
);
const fixture = fileURLToPath(
  new URL("./agent-archive-provider-fixture.py", import.meta.url)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-agent-archive-"));
const home = join(root, "host");
const tools = join(home, "bin");
const project = join(root, "Archive fixture");
const password = randomUUID();
const first = "Archive this conversation";
const follow = "Continue the unarchived conversation";
mkdirSync(home, { mode: 0o700 });
mkdirSync(tools);
mkdirSync(project);
symlinkSync(
  process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
  join(tools, "python3")
);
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
          { disabled: true, probe: false },
        ])
      ),
      codex: {
        command: "python3",
        args: [fixture, home],
        models: [{ id: "fixture", label: "Fixture model", isDefault: true }],
        defaultModel: "fixture",
        probe: false,
      },
    },
  })
);
const cli = (...args) =>
  JSON.parse(
    execFileSync(bin, ["--home", home, "--json", ...args], {
      timeout: 15_000,
      env: { PATH: tools, HOME: home },
      encoding: "utf8",
    })
  );
const json = (path) => JSON.parse(readFileSync(join(home, path), "utf8"));
const nativeLog = () => {
  const path = join(home, "archive-fixture.jsonl");
  return existsSync(path)
    ? readFileSync(path, "utf8").trim().split("\n").map(JSON.parse)
    : [];
};
const sent = [];
const replies = [];
const errors = [];
const viewport = { width: 1680, height: 1000 };
let page, browser;
let started = false;

async function connect(context, listen) {
  const page = await context.newPage();
  const base = "http://" + listen;
  page.setDefaultTimeout(10_000);
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort()
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + listen + "/ws"
      ? route.connectToServer()
      : route.close()
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, log] of [
      ["framesent", sent],
      ["framereceived", replies],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) log.push(message);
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
  await page
    .locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Archive fixture", visible: true })
    .first()
    .click();
  return page;
}

const composer = (page) =>
  page.getByRole("textbox", { name: "Message agent..." }).first();
const model = (page, name = "") =>
  page
    .getByRole("button", {
      name: new RegExp("^Select model" + (name ? ".*" + name : "")),
    })
    .filter({ visible: true })
    .first();
async function submit(page, text) {
  await composer(page).fill(text);
  await composer(page).press("Enter");
  await page
    .getByText("Fixture received: " + text, { exact: true })
    .waitFor({ timeout: 15_000 });
}

try {
  cli("daemon", "start", "--web", www);
  started = true;
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Archive fixture"
  );
  const { listen } = json("runtime/endpoint.json");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport, locale: "en-US" });
  page = await connect(context, listen);
  assert.ok(page.url().includes(workspace.id));
  await page
    .getByTestId("workspace-new-tab-button")
    .filter({ visible: true })
    .first()
    .click();
  await page
    .getByTestId("workspace-new-tab-menu-agent")
    .filter({ visible: true })
    .first()
    .click();
  await model(page).waitFor();
  if (
    !(await model(page).getAttribute("aria-label"))?.includes("Fixture model")
  ) {
    await model(page).click();
    await page
      .getByText("Fixture model", { exact: true })
      .filter({ visible: true })
      .first()
      .click();
  }

  await submit(page, first);
  const [agent] = cli("agent", "list");
  assert.ok(agent?.id);
  cli("wait", agent.id);
  const request = async (type, from = 0) => {
    const lookup = () => sent.slice(from).find((frame) => frame.type === type);
    await expect.poll(() => lookup()?.agentId).toBe(agent.id);
    return lookup();
  };
  const response = async (requestId) => {
    const lookup = () =>
      replies.find(({ payload }) => payload?.requestId === requestId);
    await expect.poll(() => lookup()?.type, { timeout: 15_000 }).toBeDefined();
    return lookup();
  };
  // /exit is the composer's built-in "Archive the current agent" action.
  await composer(page).fill("/exit");
  await composer(page).press("Enter");
  const archived = await response(
    (
      await request("archive_agent_request")
    ).requestId
  );
  assert.equal(archived.type, "agent_archived", JSON.stringify(archived));
  assert.equal(archived.payload.agentId, agent.id);
  assert.ok(Number.isFinite(Date.parse(archived.payload.archivedAt)));
  assert.deepEqual(cli("agent", "list"), []);
  assert.equal(cli("agent", "list", "--archived")[0].id, agent.id);

  await context.close();
  const replay = await browser.newContext({ viewport, locale: "en-US" });
  const fresh = sent.length;
  page = await connect(replay, listen);
  await page
    .getByTestId("workspace-header-menu-trigger")
    .filter({ visible: true })
    .first()
    .click();
  await page.getByTestId("workspace-header-archived-agents").click();
  const archivedRow = page.getByTestId(
    "archived-agents-menu-agent-" + agent.id
  );
  await expect(archivedRow).toBeVisible();
  // The current client lists the subscribed archive head without fetching a history page.
  const head = sent
    .slice(fresh)
    .find(
      ({ type, args }) =>
        type === "agent.archive.sync.request" && args?.workspaceId === workspace.id
    );
  assert.ok(head?.subscribe);
  const snapshot = await response(head.requestId);
  assert.equal(snapshot.type, "agent.archive.sync.response");
  assert.equal(snapshot.payload.error, null);
  assert.equal(snapshot.payload.sync.mode, "snapshot");
  const entries = snapshot.payload.snapshot.items.map(({ value }) => value);
  assert.deepEqual(entries.map(({ id }) => id), [agent.id]);
  assert.equal(entries[0].archivedAt, archived.payload.archivedAt);
  assert.equal(
    sent.slice(fresh).some(({ type, filter }) =>
      type === "fetch_agent_history_request" && filter?.archivedOnly
    ),
    false
  );

  await archivedRow.click();
  const callout = page.getByTestId("agent-archived-callout");
  await expect(callout).toBeVisible();
  await expect(
    page.getByText("Fixture received: " + first, { exact: true })
  ).toBeVisible();
  await expect(composer(page)).toHaveCount(0);
  const beforeRestore = sent.length;
  await callout.getByRole("button", { name: "Unarchive", exact: true }).click();
  const restored = await response(
    (
      await request("refresh_agent_request", beforeRestore)
    ).requestId
  );
  assert.equal(restored.type, "status", JSON.stringify(restored));
  assert.equal(restored.payload.timelineSize, 2, JSON.stringify(restored));
  assert.notEqual(restored.payload.historyDiverged, true);
  assert.equal(
    restored.payload.status,
    "agent_refreshed",
    JSON.stringify(restored)
  );
  await expect(callout).toHaveCount(0);
  await expect(composer(page)).toBeVisible();
  assert.deepEqual(
    cli("agent", "list").map(({ id }) => id),
    [agent.id]
  );
  await submit(page, follow);
  cli("wait", agent.id);
  const native = nativeLog();
  assert.equal(
    native.filter(({ method }) => method === "thread/start").length,
    1
  );
  assert.ok(
    native.some(
      ({ method, thread }) =>
        method === "thread/resume" && thread === "archive-fixture-thread"
    )
  );
  assert.deepEqual(
    native
      .filter(({ method }) => method === "turn/start")
      .map(({ thread, prompt }) => [thread, prompt]),
    [
      ["archive-fixture-thread", first],
      ["archive-fixture-thread", follow],
    ]
  );
  assert.deepEqual(
    cli("logs", agent.id)
      .filter(({ kind }) => kind === "user_message")
      .map(({ data }) => data.text),
    [first, follow]
  );
  for (const text of [first, follow]) {
    await expect(
      page.getByTestId("user-message").filter({ hasText: text })
    ).toHaveCount(1);
  }
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium archived an agent, found it from a clean profile, unarchived it, and continued the same native thread."
  );
} catch (error) {
  const relevant = ({ type }) =>
    /archiv|refresh_agent|fetch_agent_history|fetch_agent_request/.test(type);
  console.error("Archive requests:", sent.filter(relevant));
  console.error(
    "Archive replies:",
    JSON.stringify(
      replies.filter(
        ({ type, payload }) =>
          relevant({ type }) ||
          payload?.status === "agent_refreshed" ||
          type === "error"
      )
    )
  );
  console.error("Native fixture:", nativeLog());
  console.error(
    "Timeline frames:",
    replies
      .filter(({ type }) => /timeline|agent_stream|agent_update/.test(type))
      .slice(-24)
      .map(({ type, payload }) => [type, payload?.seq, payload?.event?.type, payload?.entries?.length])
  );
  if (page && !page.isClosed())
    console.error((await page.locator("body").innerText()).slice(0, 2500));
  const log = join(home, "logs/daemon.log");
  if (existsSync(log)) console.error(readFileSync(log, "utf8").slice(-5000));
  throw error;
} finally {
  try {
    await browser?.close();
    if (started) cli("daemon", "stop");
  } finally {
    const record = join(home, "runtime/worker.json");
    if (process.platform === "linux" && existsSync(record)) {
      try {
        const { pid } = json("runtime/worker.json");
        if (
          readFileSync("/proc/" + pid + "/cmdline", "utf8")
            .split("\0")
            .includes(record)
        )
          process.kill(pid, "SIGTERM");
      } catch (error) {
        if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
      }
    }
    rmSync(root, { recursive: true, force: true });
  }
}
