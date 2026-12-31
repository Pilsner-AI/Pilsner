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
  new URL("./agent-config-provider-fixture.py", import.meta.url)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-agent-config-"));
const home = join(root, "host");
const tools = join(home, "bin");
const project = join(root, "Config fixture");
const password = randomUUID();
const first = "Configure this fixture";
const follow = "Confirm the stored fixture settings";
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
        ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true, probe: false },
        ])
      ),
      "fixture-acp": {
        adapter: "acp",
        label: "Fixture ACP",
        command: "python3",
        args: [fixture, home],
        probe: true,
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
  const path = join(home, "acp-fixture.jsonl");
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
    .filter({ hasText: "Config fixture", visible: true })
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
const mode = (page, name = "") =>
  page
    .getByRole("button", {
      name: new RegExp("^Select agent mode" + (name ? ".*" + name : ""), "i"),
    })
    .filter({ visible: true })
    .first();
const thinking = (page, name = "") =>
  page
    .getByRole("button", {
      name: new RegExp(
        "^Select thinking option" + (name ? ".*" + name : ""),
        "i"
      ),
    })
    .filter({ visible: true })
    .first();
async function choose(page, trigger, name) {
  await trigger(page).click();
  await page
    .getByText(new RegExp("^" + name + "$", "i"))
    .filter({ visible: true })
    .last()
    .click();
  await expect(trigger(page, name)).toBeVisible();
}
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
    "Config fixture"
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
    !(await model(page).getAttribute("aria-label"))?.includes("Fixture Alpha")
  ) {
    await choose(page, model, "Fixture Alpha");
  }
  await submit(page, first);
  const [agent] = cli("agent", "list");
  cli("wait", agent.id);
  const persistedAgent = () => cli("agent", "inspect", agent.id);

  await choose(page, model, "Fixture Beta");
  await choose(page, mode, "Fixture Implement");
  await choose(page, thinking, "Fixture High");

  const mutations = [
    ["set_agent_model_request", "modelId", "beta"],
    ["set_agent_mode_request", "modeId", "implement"],
    ["set_agent_thinking_request", "thinkingOptionId", "high"],
  ];
  for (const [type, key, value] of mutations) {
    const req = sent.find(
      (frame) => frame.type === type && frame[key] === value
    );
    assert.ok(req, "The chooser did not send " + type);
    assert.equal(req.agentId, agent.id);
    const find = () =>
      replies.find(({ payload }) => payload?.requestId === req.requestId);
    await expect
      .poll(() => find()?.type)
      .toBe(type.replace(/_request$/, "_response"));
    assert.equal(find().payload.accepted, true, JSON.stringify(find()));
  }

  await context.close();
  const replay = await browser.newContext({ viewport, locale: "en-US" });
  page = await connect(replay, listen);
  await page.getByText("Fixture received: " + first, { exact: true }).waitFor();
  await expect(model(page, "Fixture Beta")).toBeVisible();
  await expect(mode(page, "Fixture Implement")).toBeVisible();
  await expect(thinking(page, "Fixture High")).toBeVisible();

  await submit(page, follow);
  cli("wait", agent.id);
  assert.deepEqual(
    cli("agent", "list").map(({ id }) => id),
    [agent.id]
  );
  const native = nativeLog();
  assert.ok(native.some(({ method }) => method === "session/load"));
  assert.deepEqual(
    native.filter(({ method }) => method === "session/prompt").at(-1),
    {
      method: "session/prompt",
      text: follow,
      settings: { models: "beta", modes: "implement", effort: "high" },
    }
  );
  assert.equal(persistedAgent().model, "beta");
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium changed an idle ACP agent's model, mode, and thinking; a fresh login restored them and the native session used them."
  );
} catch (error) {
  console.error(
    "Config requests:",
    sent.filter(({ type }) =>
      /config\.apply|set_agent_(model|mode|thinking)/.test(type)
    )
  );
  console.error(
    "Config replies:",
    replies.filter(({ type }) =>
      /config\.apply|set_agent_(model|mode|thinking)/.test(type)
    )
  );
  console.error(
    "Provider requests:",
    sent.filter(({ type }) => /provider/.test(type))
  );
  console.error(
    "Provider replies:",
    JSON.stringify(
      replies
        .filter(({ type }) => /provider|^error$/.test(type))
        .map(({ type, payload }) => ({
          type,
          error: payload.error,
          entries: payload.entries?.filter(
            ({ provider }) => provider === "fixture-acp"
          ),
          requestId: payload.requestId,
        }))
    )
  );
  console.error("Native fixture:", nativeLog());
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
