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
    fileURLToPath(new URL("../packages/app/dist", import.meta.url)),
);
assert.ok(
  existsSync(join(web, "index.html")),
  "Build the production workspace web app first",
);
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url,
);
const { chromium, expect } = require("@playwright/test");
const fixture = fileURLToPath(
  new URL("./test-support/switch-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-switch-"));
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
        ["claude", "copilot", "omp", "opencode"].map((id) => [
          id,
          { disabled: true },
        ]),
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
      pi: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, "pi", root],
        probe: false,
        models: [{ id: "pi-fixture", label: "Pi Fixture", isDefault: true }],
        defaultModel: "pi-fixture",
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    }),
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
      : route.abort(),
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + server.listen + "/ws"
      ? route.connectToServer()
      : route.close(),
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
  page.getByRole("textbox", { name: "Message agent..." }).first();
const marker = () => page.getByTestId("provider-switch-marker");
const banner = () => page.getByTestId("staged-provider-switch-banner");
const requests = () =>
  sent.filter((frame) => frame.type === "agent.provider.switch.request");
const prompts = () => native().filter((row) => row.method === "prompt");
const userMessage = (prompt) =>
  page.getByTestId("user-message").filter({ hasText: prompt });
const inspect = (id) => cli("agent", "inspect", id);

async function stagePi() {
  await page
    .getByRole("button", { name: /^Select model/ })
    .filter({ visible: true })
    .first()
    .click();
  const picker = page.getByTestId("combobox-desktop-container");
  const back = picker.getByTestId("sheet-header-back");
  if (await back.isVisible()) await back.click();
  await picker.getByTestId("model-provider-pi").click();
  await picker.getByTestId("model-row-pi-pi-fixture").click();
  await expect(banner()).toContainText(/\bpi\b/i);
}

async function submit(prompt, count) {
  await composer().fill(prompt);
  await composer().press("Enter");
  await expect.poll(() => prompts().length).toBe(count);
  await expect(userMessage(prompt)).toHaveCount(1);
  await expect(userMessage(prompt)).toBeVisible();
}

try {
  const host = start();
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Provider switch fixture",
  );
  const initial = "Remember the original Codex conversation";
  const switched = "Continue this conversation on Pi";
  const follow = "An ordinary follow-up on Pi";
  const agent = cli(
    "run",
    "--workspace",
    workspace.id,
    "--model",
    "codex-fixture",
    "--title",
    "Provider migration fixture",
    initial,
  );
  assert.equal(agent.provider, "codex");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const profile = await connect(host, workspace.id, agent.id);
  const route = page.url();
  await expect(
    page.getByText("Codex fixture answer", { exact: true }),
  ).toBeVisible();

  await stagePi();
  assert.equal(inspect(agent.id).provider, "codex");
  assert.deepEqual(requests(), []);
  await submit(switched, 2);
  const switchRequest = requests().at(-1);
  assert.equal(requests().length, 1);
  assert.equal(switchRequest.agentId, agent.id);
  assert.deepEqual(switchRequest.expectedOrigin, {
    provider: "codex", workspaceId: workspace.id, cwd: workspace.cwd,
  });
  assert.equal(switchRequest.provider, "pi");
  assert.equal(switchRequest.model, "pi-fixture");
  const reply = () =>
    replies.find(
      (frame) => frame.payload?.requestId === switchRequest.requestId,
    );
  await expect.poll(() => reply()?.payload?.accepted).toBe(true);
  assert.equal(reply().type, "agent.provider.switch.response");
  assert.equal(cli("wait", agent.id).status, "idle");
  assert.equal(inspect(agent.id).provider, "pi");
  assert.equal(page.url(), route);
  await expect(banner()).toHaveCount(0);
  await expect(
    page.getByText("Pi fixture answer", { exact: true }),
  ).toBeVisible();
  await expect(userMessage(switched)).not.toContainText("chat-history-summary");
  await expect(marker()).toHaveCount(1);
  await marker().getByTestId("provider-switch-marker-toggle").click();
  const details = marker().getByTestId("provider-switch-marker-details");
  await expect(details).toContainText(/\bcodex\b/i);
  await expect(details).toContainText(/\bpi\b/i);
  await marker().getByTestId("provider-switch-marker-toggle").click();
  const nativeSwitch = prompts()[1];
  assert.equal(nativeSwitch.provider, "pi");
  assert.notEqual(nativeSwitch.session, agent.sessionId);
  assert.match(
    nativeSwitch.prompt,
    /<chat-history-summary>[\s\S]*Remember the original Codex conversation[\s\S]*<\/chat-history-summary>/,
  );
  assert.equal(nativeSwitch.prompt.split(initial).length, 2);
  assert.doesNotMatch(
    nativeSwitch.prompt,
    /raw-tool-|private-reasoning-sentinel/,
  );
  await profile.close();

  const replay = await connect(host, workspace.id, agent.id);
  await expect(userMessage(initial)).toBeVisible();
  await expect(userMessage(switched)).toBeVisible();
  await expect(marker()).toHaveCount(1);
  await submit(follow, 3);
  assert.equal(cli("wait", agent.id).status, "idle");
  assert.deepEqual(prompts()[2], {
    provider: "pi",
    method: "prompt",
    session: nativeSwitch.session,
    prompt: follow,
  });
  assert.equal(requests().length, 1);
  assert.equal(inspect(agent.id).sessionId, nativeSwitch.session);
  assert.deepEqual(
    cli("logs", agent.id)
      .filter((event) => event.kind === "user_message")
      .map((event) => event.data.text),
    [initial, switched, follow],
  );
  assert.deepEqual(errors, []);
  await replay.close();
  console.log(
    "PASS: production Chromium switched Codex to Pi in the composer, replayed the marker, and sent a plain follow-up on the same Pi session.",
  );
} catch (error) {
  const relevant = (frame) =>
    /switch|fetch_agent_timeline|^error$/.test(frame.type);
  console.error("Switch requests:", sent.filter(relevant).slice(-10));
  console.error(
    "Switch replies:",
    JSON.stringify(replies.filter(relevant).slice(-10)).slice(0, 7000),
  );
  if (page && !page.isClosed()) {
    console.error(
      "Page:",
      (
        await page
          .locator("body")
          .innerText({ timeout: 2000 })
          .catch(() => "")
      ).slice(0, 2500),
    );
  }
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    await stop();
    rmSync(root, { recursive: true, force: true });
  }
}
