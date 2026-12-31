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
const fixture = fileURLToPath(
  new URL("./queue-provider-fixture.py", import.meta.url)
);
assert.ok(
  existsSync(join(www, "index.html")),
  "Build the production workspace web app first"
);

const root = mkdtempSync(join(tmpdir(), "pilsner-queue-browser-"));
const home = join(root, "host");
const tools = join(home, "bin");
const project = join(root, "Queue fixture");
const password = randomUUID();
const first = "Hold fixture turn";
const discard = "Cancel this queued draft";
const draft = "Edit this queued draft";
const revised = "Send the revised queued draft";
const recovered = "Send after reconnect";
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
        ["claude", "copilot", "omp", "opencode", "pi"].map((name) => [
          name,
          { disabled: true, probe: false },
        ])
      ),
      codex: {
        command: "python3",
        args: [fixture, home],
        models: [
          { id: "queue-fixture", label: "Fixture model", isDefault: true },
        ],
        defaultModel: "queue-fixture",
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
const providerEvents = () => {
  const file = join(home, "provider-events.jsonl");
  return existsSync(file)
    ? readFileSync(file, "utf8").trim().split("\n").map(JSON.parse)
    : [];
};
const sockets = [];
const frames = [];
const requests = [];
const errors = [];
let browser, page, agent;
let started = false;
let online = true;

try {
  cli("daemon", "start", "--web", www);
  started = true;
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Queue fixture"
  );
  const { listen } = JSON.parse(
    readFileSync(join(home, "runtime/endpoint.json"))
  );
  const base = "http://" + listen;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
  });
  page.setDefaultTimeout(8_000);
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort()
  );
  await page.routeWebSocket("**", (route) => {
    if (!online || route.url() !== "ws://" + listen + "/ws")
      return route.close();
    sockets.push(route);
    return route.connectToServer();
  });
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    ws.on("framesent", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{")) {
        const { message } = JSON.parse(payload);
        if (message) requests.push(message);
      }
    });
    ws.on("framereceived", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{")) {
        const { message } = JSON.parse(payload);
        if (message) frames.push(message);
      }
    });
  });
  const queueReplies = (type) =>
    frames.filter((frame) => frame.type === "agent.queue." + type);
  const waitForQueueReply = async (type, after = 0) => {
    await expect
      .poll(() => queueReplies(type).length, { timeout: 15_000 })
      .toBeGreaterThan(after);
    const reply = queueReplies(type).at(-1).payload;
    assert.equal(reply.error, null, JSON.stringify(reply));
    return reply;
  };

  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  await page
    .locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Queue fixture", visible: true })
    .first()
    .click();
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
  const model = page
    .getByRole("button", { name: /^Select model/ })
    .filter({ visible: true })
    .first();
  await model.waitFor();
  if (!(await model.getAttribute("aria-label"))?.includes("Fixture model")) {
    await model.click();
    await page
      .getByText("Fixture model", { exact: true })
      .filter({ visible: true })
      .first()
      .click();
  }
  const composer = page
    .getByRole("textbox", { name: "Message agent..." })
    .first();
  await composer.fill(first);
  await composer.press("Enter");
  await page
    .getByText("Waiting for a queue action.", { exact: true })
    .waitFor({ timeout: 15_000 });
  await waitForQueueReply("sync.response");
  const agents = cli("agent", "list");
  assert.equal(agents.length, 1);
  agent = agents[0].id;
  const persistedQueue = () => cli("queue", "list", agent);
  const messages = (text) =>
    page.getByTestId("user-message").filter({ hasText: text });
  const queue = page.getByRole("list", { name: "Queued messages" });
  const row = (text) => queue.getByRole("listitem").filter({ hasText: text });
  const enqueue = async (text) => {
    await composer.fill(text);
    await composer.press("Control+Enter");
    await expect(row(text)).toBeVisible();
    await expect(composer).toHaveValue("");
    await expect(messages(text)).toHaveCount(0);
  };

  await enqueue(discard);
  await enqueue(draft);
  assert.deepEqual(
    persistedQueue().map((item) => item.prompt),
    [discard, draft]
  );
  await row(discard)
    .getByRole("button", { name: "Cancel queued message" })
    .click();
  const withdrawn = await waitForQueueReply("withdraw.response");
  assert.equal(withdrawn.withdrawn, true);
  await expect(row(discard)).toHaveCount(0);

  const priorWithdraws = queueReplies("withdraw.response").length;
  await row(draft).getByRole("button", { name: "Edit queued message" }).click();
  const edited = await waitForQueueReply("withdraw.response", priorWithdraws);
  assert.equal(edited.withdrawn, true);
  assert.equal(edited.item?.text, draft);
  await expect(composer).toHaveValue(draft);
  await expect(row(draft)).toHaveCount(0);
  assert.deepEqual(persistedQueue(), []);
  await enqueue(revised);

  await page
    .getByRole("button", { name: "Stop agent", exact: true })
    .filter({ visible: true })
    .first()
    .click();
  const pause = page.getByText("Queue paused until you send a message", {
    exact: true,
  });
  await expect.poll(providerEvents).toEqual([
    { kind: "start", text: first },
    { kind: "interrupt", text: first },
  ]);
  assert.deepEqual(
    persistedQueue().map(({ prompt, held }) => ({ prompt, held })),
    [{ prompt: revised, held: true }]
  );
  await expect(pause).toBeVisible({ timeout: 15_000 });

  const priorSockets = sockets.length;
  const priorQueueSync = queueReplies("sync.response").length;
  online = false;
  await sockets.at(-1).close({ code: 1012, reason: "Fixture reconnect" });
  const [held] = persistedQueue();
  cli("queue", "edit", agent, held.id, recovered);
  assert.deepEqual(
    persistedQueue().map(({ id, prompt, held }) => ({ id, prompt, held })),
    [{ id: held.id, prompt: recovered, held: true }]
  );
  online = true;
  await expect
    .poll(() => sockets.length, { timeout: 20_000 })
    .toBeGreaterThan(priorSockets);
  const sync = await waitForQueueReply("sync.response", priorQueueSync);
  assert.equal(sync.sync.mode, "snapshot");
  assert.equal(sync.snapshot.meta.held, true);
  assert.equal(sync.snapshot.items.length, 1);
  const queued = sync.snapshot.items[0].value;
  const outbound = requests.find(
    ({ type, text }) =>
      type === "send_agent_message_request" && text === revised
  );
  assert.ok(outbound?.messageId);
  assert.equal(queued.id, outbound.messageId);
  assert.equal(queued.text, recovered);
  await expect(pause).toBeVisible();
  await expect(row(revised)).toHaveCount(0);
  await expect(row(recovered)).toHaveCount(1);
  await expect(messages(recovered)).toHaveCount(0);

  await row(recovered)
    .getByRole("button", { name: "Send queued message now" })
    .click();
  const promoted = await waitForQueueReply("promote.response");
  assert.equal(promoted.promoted, true, JSON.stringify(promoted));
  assert.equal(promoted.messageId, queued.id);
  await expect(
    page.getByText("Fixture received: " + recovered, { exact: true })
  ).toBeVisible();
  await expect(messages(recovered)).toHaveCount(1);
  await expect(row(revised)).toHaveCount(0);
  await expect(row(recovered)).toHaveCount(0);
  assert.deepEqual(persistedQueue(), []);
  assert.deepEqual(providerEvents(), [
    { kind: "start", text: first },
    { kind: "interrupt", text: first },
    { kind: "start", text: recovered },
  ]);
  assert.deepEqual(
    cli("logs", agent)
      .filter((row) => row.kind === "user_message")
      .map((row) => row.data.text),
    [first, recovered]
  );
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium queued, canceled, edited, stopped, reconnected, and sent one held prompt."
  );
} catch (error) {
  const diagnostic = (type) =>
    type.startsWith("agent.queue.") ||
    type.startsWith("cancel_agent_") ||
    type.startsWith("send_agent_message_") ||
    type === "error";
  console.error(
    "Queue requests:",
    JSON.stringify(requests.filter(({ type }) => diagnostic(type)))
  );
  console.error(
    "Queue replies:",
    JSON.stringify(frames.filter(({ type }) => diagnostic(type)))
  );
  console.error("Synthetic provider:", providerEvents());
  if (agent) {
    try {
      console.error("Persisted queue:", cli("queue", "list", agent));
    } catch (failure) {
      console.error("Queue inspection failed:", failure.message);
    }
  }
  if (page)
    console.error((await page.locator("body").innerText()).slice(0, 2000));
  const log = join(home, "logs/daemon.log");
  if (existsSync(log)) console.error(readFileSync(log, "utf8").slice(-4000));
  throw error;
} finally {
  try {
    await browser?.close();
    if (started) cli("daemon", "stop");
  } finally {
    const record = join(home, "runtime/worker.json");
    if (process.platform === "linux" && existsSync(record)) {
      try {
        const { pid } = JSON.parse(readFileSync(record));
        if (
          readFileSync("/proc/" + pid + "/cmdline", "utf8")
            .split("\0")
            .includes(record)
        ) {
          process.kill(pid, "SIGTERM");
        }
      } catch (error) {
        if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
      }
    }
    rmSync(root, { recursive: true, force: true });
  }
}
