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
const binary = resolve(process.argv[2]);
const web = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url))
);
assert.ok(
  existsSync(join(web, "index.html")),
  "Build the production workspace web app first"
);
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url
);
const { chromium, expect } = require("@playwright/test");
const fixture = fileURLToPath(
  new URL("./test-support/switch-provider.py", import.meta.url)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-fork-"));
const home = join(root, "home");
const project = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
const password = randomUUID();
mkdirSync(home, { mode: 0o700 });
mkdirSync(project, { mode: 0o700 });
writeFileSync(join(home, "password"), password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "password"),
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ])
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, "codex", root],
        probe: false,
        models: [
          { id: "codex-fixture", label: "Codex Fixture", isDefault: true },
        ],
        defaultModel: "codex-fixture",
      },
    },
  }),
  { mode: 0o600 }
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    })
  );
const native = () => {
  const journal = join(root, "native.jsonl");
  return existsSync(journal)
    ? readFileSync(journal, "utf8")
        .trim()
        .split("\n")
        .filter(Boolean)
        .map(JSON.parse)
    : [];
};
const sent = [],
  replies = [],
  errors = [];
let started = false,
  browser,
  page;

function start() {
  const server = cli("daemon", "start", "--web", web);
  started = true;
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  return { ...server, listen };
}

async function stop() {
  if (!started) return;
  cli("daemon", "stop");
  await expect.poll(() => existsSync(endpoint)).toBe(false);
  started = false;
}

async function connect(server, workspace, id) {
  const context = await browser.newContext({
    viewport: { width: 1680, height: 1000 },
    locale: "en-US",
    serviceWorkers: "block",
  });
  page = await context.newPage();
  page.setDefaultTimeout(12_000);
  const base = "http://" + server.listen;
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort()
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + server.listen + "/ws"
      ? route.connectToServer()
      : route.close()
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, bucket] of [
      ["framesent", sent],
      ["framereceived", replies],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) bucket.push(message);
        }
      });
    }
  });
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(server.listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  await page
    .getByTestId(`sidebar-workspace-row-${server.serverId}:${workspace}`)
    .filter({ visible: true })
    .click();
  await page
    .getByTestId("workspace-tab-agent_" + id)
    .filter({ visible: true })
    .first()
    .click();
  await expect(composer()).toBeEditable();
  return context;
}

const composer = () =>
  page
    .getByRole("textbox", { name: "Message agent..." })
    .filter({ visible: true })
    .first();
const prompts = () => native().filter((row) => row.method === "prompt");
const earlier = "The orchard plan includes a greenhouse";
const later = "The later irrigation plan must stay on the source";
const follow = "Continue with a greenhouse materials list";
const answer = "Codex fixture answer";
const row = (text) =>
  page.getByTestId("user-message").filter({ hasText: text, visible: true });
const sourceTab = (id) =>
  page.getByTestId("workspace-tab-agent_" + id).filter({ visible: true });
const draftTab = () =>
  page
    .locator('[data-testid^="workspace-tab-draft_"]')
    .filter({ visible: true });

try {
  const server = start();
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Fork fixture"
  );
  const source = cli(
    "run",
    "--workspace",
    workspace.id,
    "--model",
    "codex-fixture",
    "--title",
    "Source conversation",
    earlier
  );
  cli("send", source.id, later);
  cli("wait", source.id);
  const original = prompts();
  assert.deepEqual(
    original.map(({ prompt }) => prompt),
    [earlier, later]
  );
  assert.equal(original[0].session, original[1].session);
  const originalLogs = cli("logs", source.id);
  const firstReply = originalLogs.find(({ kind }) => kind === "text_delta");
  assert.equal(firstReply.data.text, answer);

  browser = await chromium.launch({ channel: "chrome", headless: true });
  await connect(server, workspace.id, source.id);
  const status = replies.find(
    ({ type, payload }) => type === "status" && payload.status === "server_info"
  );
  assert.equal(status?.payload.features?.agentForkContext, true);
  assert.equal(status?.payload.features?.agentForkContextCursor, true);
  await expect(row(earlier)).toHaveCount(1);
  await expect(row(later)).toHaveCount(1);
  await expect(
    page.getByText(answer, { exact: true }).filter({ visible: true })
  ).toHaveCount(2);
  const forks = page
    .getByTestId("assistant-fork-menu-trigger")
    .filter({ visible: true });
  await expect(forks).toHaveCount(2);
  await expect(draftTab()).toHaveCount(0);
  await forks.first().click();
  await page.getByTestId("assistant-fork-menu-new-tab").click();

  const chatHistory = page
    .getByTestId("composer-chat-history-attachment-pill")
    .filter({ visible: true });
  await expect(chatHistory).toHaveCount(1);
  await expect(draftTab()).toHaveCount(1);
  const requests = sent.filter(
    ({ type }) => type === "agent.fork_context.request"
  );
  assert.equal(requests.length, 1);
  const request = requests[0];
  assert.equal(request.agentId, source.id);
  assert.equal(request.boundaryCursor?.seq, firstReply.seq);
  assert.ok(request.boundaryCursor.epoch);
  const response = replies.find(
    ({ type, payload }) =>
      type === "agent.fork_context.response" &&
      payload.requestId === request.requestId
  )?.payload;
  assert.equal(response?.error, null);
  assert.deepEqual(response.boundaryCursor, request.boundaryCursor);
  const attachment = response.attachment;
  assert.equal(attachment.type, "text");
  assert.equal(attachment.mimeType, "text/plain");
  assert.equal(attachment.contextKind, "chat_history");
  assert.ok(attachment.text.includes(earlier));
  assert.ok(attachment.text.includes(answer));
  assert.ok(!attachment.text.includes(later));
  assert.doesNotMatch(
    attachment.text,
    /private-reasoning-sentinel|raw-tool-output-sentinel/
  );
  await expect(sourceTab(source.id)).toHaveCount(1);
  assert.deepEqual(
    cli("agent", "list").map(({ id }) => id),
    [source.id]
  );
  assert.deepEqual(prompts(), original);

  const sendStart = sent.length;
  await composer().fill(follow);
  await composer().press("Enter");
  await expect.poll(() => prompts().length).toBe(3);
  const submitted = sent
    .slice(sendStart)
    .filter((frame) =>
      JSON.stringify(frame.attachments ?? []).includes(earlier)
    );
  assert.equal(submitted.length, 1);
  assert.deepEqual(submitted[0].attachments, [attachment]);
  await expect.poll(() => cli("agent", "list").length).toBe(2);
  const branch = cli("agent", "list").find(({ id }) => id !== source.id);
  cli("wait", branch.id);
  const [first, second, forked] = prompts();
  assert.deepEqual([first, second], original);
  assert.notEqual(forked.session, original[0].session);
  assert.equal(forked.prompt.split(earlier).length - 1, 1);
  assert.ok(!forked.prompt.includes(later));
  assert.ok(forked.prompt.endsWith(follow));
  assert.ok(forked.prompt.indexOf(earlier) < forked.prompt.indexOf(follow));
  const branchLogs = cli("logs", branch.id);
  assert.deepEqual(
    branchLogs
      .filter(({ kind }) => kind === "user_message")
      .map(({ data }) => data.text),
    [follow]
  );
  assert.deepEqual(cli("logs", source.id), originalLogs);
  await expect(row(follow)).toHaveCount(1);
  await sourceTab(source.id).click();
  await expect(row(earlier)).toHaveCount(1);
  await expect(row(later)).toHaveCount(1);
  await expect(row(follow)).toHaveCount(0);
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium forked an earlier reply into a separate draft and sent one curated history attachment."
  );
} catch (error) {
  console.error(
    "Fork requests:",
    sent.filter(({ type }) => type.includes("fork"))
  );
  console.error(
    "Fork replies:",
    replies.filter(({ type }) => type.includes("fork"))
  );
  console.error("Synthetic provider journal:", native());
  if (page && !page.isClosed()) {
    console.error((await page.locator("body").innerText()).slice(0, 2500));
  }
  throw error;
} finally {
  try {
    await browser?.close();
    await stop();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
