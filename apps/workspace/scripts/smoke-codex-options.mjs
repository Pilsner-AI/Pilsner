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
  new URL("./test-support/options-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-options-"));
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
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, root],
        probe: true,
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
  const journal = join(root, "calls.jsonl");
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
const plan = () =>
  page.getByTestId("agent-feature-plan_mode").filter({ visible: true }).first();
const speed = (label) =>
  page
    .getByRole("button", { name: "Speed: " + label, exact: true })
    .filter({ visible: true });
const isOptionRequest = (frame) =>
  ["set_agent_feature_request", "agent.config.apply.request"].includes(
    frame.type,
  );
const optionValue = (frame, key) =>
  frame.type === "set_agent_feature_request"
    ? frame.featureId === key
      ? frame.value
      : undefined
    : (frame.config?.options?.[key] ?? frame.config?.featureValues?.[key]);

async function expectAccepted(index, id, key, value) {
  const request = () =>
    sent
      .slice(index)
      .find(
        (frame) => isOptionRequest(frame) && optionValue(frame, key) === value,
      );
  await expect.poll(() => request()?.agentId).toBe(id);
  const reply = () =>
    replies.find((frame) => frame.payload?.requestId === request().requestId);
  await expect.poll(() => reply()?.payload?.accepted).toBe(true);
  assert.equal(reply().payload.error, null);
}

async function submit(id, text) {
  await composer().fill(text);
  await composer().press("Enter");
  await expect(page.getByText("Fixture: " + text, { exact: true })).toBeVisible(
    { timeout: 15_000 },
  );
  assert.equal(cli("wait", id).status, "idle");
}

function verifyTurn(prompt) {
  const turns = native().filter(
    ({ method, params }) =>
      method === "turn/start" && params.input[0].text === prompt,
  );
  assert.equal(turns.length, 1);
  const { params } = turns[0];
  assert.equal(params.threadId, "options-fixture-thread");
  assert.equal(params.model, "options-fixture");
  assert.equal(params.serviceTier, "priority");
  assert.equal(params.collaborationMode.mode, "plan");
  assert.equal(params.collaborationMode.settings.model, "options-fixture");
}

try {
  const initialHost = start();
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Options fixture",
  );
  const initial = "Open the options fixture conversation";
  const agent = cli(
    "run",
    "--workspace",
    workspace.id,
    "--model",
    "options-fixture",
    "--thinking",
    "medium",
    initial,
  );
  assert.equal(agent.sessionId, "options-fixture-thread");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const profile = await connect(initialHost, workspace.id, agent.id);
  await expect(
    page.getByText("Fixture: " + initial, { exact: true }),
  ).toBeVisible();

  const beforePlan = sent.length;
  await expect(plan()).toHaveAccessibleName("Plan: Off");
  await plan().click();
  await expectAccepted(beforePlan, agent.id, "plan_mode", true);
  await expect(plan()).toHaveAccessibleName("Plan: On");

  const beforeSpeed = sent.length;
  await speed("Normal").click();
  await page.getByRole("option", { name: "Fast", exact: true }).click();
  await expectAccepted(beforeSpeed, agent.id, "service_tier", "priority");
  await expect(speed("Fast")).toBeVisible();

  const first = "Use Plan and Fast";
  await submit(agent.id, first);
  verifyTurn(first);
  await profile.close();
  await stop();

  const restartedHost = start();
  assert.equal(restartedHost.serverId, initialHost.serverId);
  const cleanProfile = await connect(restartedHost, workspace.id, agent.id);
  await expect(
    page.getByText("Fixture: " + first, { exact: true }),
  ).toBeVisible();
  await expect(plan()).toHaveAccessibleName("Plan: On");
  await expect(speed("Fast")).toBeVisible();
  const follow = "Keep Plan and Fast after a fresh login";
  await submit(agent.id, follow);
  verifyTurn(follow);
  assert.equal(cli("agent", "inspect", agent.id).sessionId, agent.sessionId);
  assert.equal(
    native().filter(({ method }) => method === "thread/start").length,
    1,
  );
  assert.ok(
    native().some(
      ({ method, params }) =>
        method === "thread/resume" && params.threadId === agent.sessionId,
    ),
  );
  assert.deepEqual(errors, []);
  await cleanProfile.close();
  console.log(
    "PASS: Chromium chose Codex Plan and Fast, restored both in a fresh login, and used them on the same native thread.",
  );
} catch (error) {
  const relevant = ({ type }) =>
    /provider.controls|provider_features|set_agent_feature|config\.apply|list_commands/.test(
      type,
    );
  console.error("Option requests:", sent.filter(relevant).slice(-15));
  console.error(
    "Option replies:",
    JSON.stringify(
      replies
        .filter((frame) => relevant(frame) || /error/.test(frame.type))
        .slice(-15),
    ).slice(0, 9000),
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
    console.error(
      "Controls:",
      await page
        .locator('[data-testid^="agent-feature-"]')
        .evaluateAll((nodes) =>
          nodes.map((node) => [
            node.getAttribute("data-testid"),
            node.getAttribute("aria-label"),
            node.getAttribute("aria-pressed"),
          ]),
        ),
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
