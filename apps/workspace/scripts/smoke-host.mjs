import assert from "node:assert/strict";
import { _electron, chromium } from "playwright";
import { execFileSync } from "node:child_process";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  rmSync,
  symlinkSync,
  existsSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const bin = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), "pilsner-browser-"));
const dir = join(root, "host");
mkdirSync(dir, { mode: 0o700 });
const password = randomUUID();
const www = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url))
);
const fixture = fileURLToPath(
  new URL("./browser-provider-fixture.py", import.meta.url)
);
const tools = join(dir, "bin");
mkdirSync(tools);
symlinkSync(
  process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
  join(tools, "python3")
);
const cli = (...args) =>
  JSON.parse(
    execFileSync(bin, ["--home", dir, "--json", ...args], {
      timeout: 15000,
      env: { PATH: tools, HOME: dir },
      encoding: "utf8",
    })
  );
const project = join(root, "Orchard");
mkdirSync(project);
writeFileSync(join(dir, "pw"), password, { mode: 0o600 });
writeFileSync(
  join(dir, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(dir, "pw"),
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((name) => [
          name,
          { disabled: true, probe: false },
        ])
      ),
      codex: {
        command: "python3",
        args: [fixture, dir],
        models: [
          { id: "fixture-model", label: "Fixture model", isDefault: true },
        ],
        defaultModel: "fixture-model",
        probe: false,
      },
    },
  })
);
let browser,
  desktop,
  page,
  started = false;
const messages = new Set();
const errors = [];
const replies = [];
const sockets = [];
let online = true;
let canonicalPages = 0;
try {
  cli("daemon", "start", "--web", www);
  started = true;
  const workspace = cli("workspace", "create", project, "--name", "Citrus");
  const { listen } = JSON.parse(
    readFileSync(join(dir, "runtime/endpoint.json"))
  );
  const base = "http://" + listen;
  const executablePath = process.env.PILSNER_TEST_DESKTOP;
  if (executablePath) {
    desktop = await _electron.launch({
      executablePath,
      args:
        process.env.PILSNER_TEST_DESKTOP_NO_SANDBOX === "1"
          ? ["--no-sandbox"]
          : [],
      env: {
        ...process.env,
        PILSNER_DESKTOP_RENDERER: base,
        XDG_CONFIG_HOME: join(dir, "electron-config"),
        XDG_CACHE_HOME: join(dir, "electron-cache"),
        XDG_DATA_HOME: join(dir, "electron-data"),
      },
    });
    page = await desktop.firstWindow();
  } else {
    browser = await chromium.launch({ channel: "chrome", headless: true });
    page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  }
  page.setDefaultTimeout(7500);
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort()
  );
  await page.routeWebSocket("**", (route) => {
    if (route.url() !== "ws://" + listen + "/ws" || !online) {
      return route.close({
        code: 1012,
        reason: "Fixture connection unavailable",
      });
    }
    sockets.push(route);
    return route.connectToServer();
  });
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("websocket", (ws) => {
    ws.on("framesent", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{")) {
        const frame = JSON.parse(payload);
        messages.add(frame.message?.type ?? frame.type);
        if (
          frame.message?.type === "fetch_agent_timeline_request" &&
          frame.message.projection === "canonical"
        )
          canonicalPages++;
      }
    });
    ws.on("framereceived", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{")) {
        const message = JSON.parse(payload).message;
        if (message)
          replies.push({ type: message.type, payload: message.payload });
      }
    });
  });

  await page.addInitScript(() => {
    const instantiate = WebAssembly.instantiateStreaming.bind(WebAssembly);
    globalThis.pilsnerFixtureProjections = new Set();
    WebAssembly.instantiateStreaming = async (...arguments_) => {
      const { module, instance } = await instantiate(...arguments_);
      const api = instance.exports;
      if (typeof api.process_workspace !== "function")
        return { module, instance };
      let input = 0;
      let length = 0;
      return {
        module,
        instance: {
          exports: {
            ...api,
            reserve_input(size) {
              input = api.reserve_input(size);
              length = size;
              return input;
            },
            process_workspace() {
              const { kind } = JSON.parse(
                new TextDecoder().decode(
                  new Uint8Array(api.memory.buffer, input, length)
                )
              );
              const size = api.process_workspace();
              if (size) globalThis.pilsnerFixtureProjections.add(kind);
              return size;
            },
          },
        },
      };
    };
  });
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator("input").first().waitFor();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  await page.getByText("Orchard", { exact: true }).first().waitFor();
  const sidebar = page
    .locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Citrus", visible: true });
  await sidebar.first().click();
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
  const prompt = "Grow a citrus tree";
  await composer.fill(prompt);
  await composer.press("Enter");
  const waitForReply = async (predicate, description) => {
    for (let i = 0; i < 300; i++) {
      const match = replies.find(predicate);
      if (match) return match.payload;
      await delay(50);
    }
    throw new Error("The daemon did not " + description);
  };
  const newAgent = await waitForReply(
    ({ type, payload }) =>
      payload.agent?.id &&
      (type === "agent.create.response" ||
        (type === "status" && payload.status === "agent_created")),
    "return the newly created agent"
  );
  await waitForReply(
    ({ type, payload }) =>
      type === "agent.timeline.set_subscription.response" &&
      payload.agentIds?.includes(newAgent.agent.id),
    "subscribe the browser to the new agent's timeline"
  );
  writeFileSync(join(dir, "begin-stream"), "");
  await page.getByText("The seed has sprouted.", { exact: true }).waitFor();
  assert.ok(
    messages.has("agent.create.request") || messages.has("create_agent_request")
  );
  assert.ok(
    replies.some(
      ({ type, payload }) =>
        type === "agent_stream" &&
        payload.event?.item?.text === "The seed has sprouted."
    )
  );

  online = false;
  await sockets.at(-1).close({ code: 1012, reason: "Fixture restart" });
  writeFileSync(join(dir, "release-stream"), "");
  // Finish the provider turn while the client is disconnected. The next socket
  // must hydrate the missing delta without duplicating the first fragment.
  const agents = cli("agent", "list");
  assert.equal(agents.length, 1);
  assert.equal(agents[0].id, newAgent.agent.id);
  cli("wait", agents[0].id);
  const priorSockets = sockets.length;
  const priorCanonicalPages = canonicalPages;
  online = true;
  await page
    .getByText("The seed has sprouted. The orchard is growing.", {
      exact: true,
    })
    .waitFor({ timeout: 20_000 });
  assert.ok(sockets.length > priorSockets);
  assert.ok(
    canonicalPages > priorCanonicalPages,
    "Reconnect requests canonical history for Rust projection"
  );
  assert.equal(
    await page.getByTestId("user-message").filter({ hasText: prompt }).count(),
    1
  );
  assert.equal(
    await page
      .getByText("The seed has sprouted. The orchard is growing.", {
        exact: true,
      })
      .count(),
    1
  );

  await composer.fill("How should I care for it?");
  await composer.press("Enter");
  await page
    .getByText("Water it slowly. Give it plenty of light.", { exact: true })
    .waitFor();
  assert.ok(messages.has("send_agent_message_request"));
  assert.equal(
    await page
      .getByTestId("user-message")
      .filter({ hasText: "How should I care for it?" })
      .count(),
    1
  );
  const rows = cli("logs", agents[0].id);
  await page.keyboard.press("Control+k");
  await page.getByTestId("command-center-input").fill("Citrus");
  if (desktop) {
    assert.equal(
      await page.evaluate(() => globalThis.pilsnerNativeProjection?.version),
      1
    );
    await page.waitForFunction(
      () => !globalThis.pilsnerFixtureProjections.size
    );
  } else {
    await page.waitForFunction(() =>
      ["sidebar", "search"].every((kind) =>
        globalThis.pilsnerFixtureProjections.has(kind)
      )
    );
  }
  await page.keyboard.press("Escape");
  assert.deepEqual(
    rows
      .filter((row) => row.kind === "user_message")
      .map((row) => row.data.text),
    [prompt, "How should I care for it?"]
  );
  const projection = await page.evaluate(async () => {
    const rows = ["pea", "ch"].map((text, i) => ({
      seqStart: i + 1,
      seqEnd: i + 1,
      item: { type: "assistant_message", text },
      sourceSeqRanges: [{ startSeq: i + 1, endSeq: i + 1 }],
      collapsed: [],
      provider: "codex",
    }));
    if (globalThis.pilsnerNativeProjection?.version === 1) {
      const bridge = globalThis.pilsnerNativeProjection;
      const workspace = JSON.parse(
        bridge.workspace(
          JSON.stringify({
            id: 65000,
            kind: "search",
            removed: [],
            changed: [],
            tokens: [],
          })
        )
      );
      if (workspace.length !== 0)
        throw new Error("Unexpected native search fixture");
      bridge.workspace(JSON.stringify({ id: 65000, kind: "release" }));
      return { rows: JSON.parse(await bridge.timeline(JSON.stringify(rows))) };
    }
    const worker = new Worker("/pilsner-worker.js");
    const reply = new Promise((resolve, reject) => {
      worker.onmessage = ({ data }) => resolve(data);
      worker.onerror = reject;
      setTimeout(
        () => reject(new Error("Rust projection did not answer")),
        5000
      );
    });
    worker.postMessage({
      id: 1,
      rows,
    });
    try {
      return await reply;
    } finally {
      worker.terminate();
    }
  });
  assert.equal(projection.rows.length, 1);
  assert.equal(projection.rows[0].item.text, "peach");
  assert.deepEqual(projection.rows[0].sourceSeqRanges, [
    { startSeq: 1, endSeq: 2 },
  ]);
  assert.deepEqual(errors, []);
  console.log(
    `PASS: ${
      desktop ? "native desktop" : "browser"
    } selected a Rust workspace, created an agent, streamed a response, reconnected without duplicates, and sent a follow-up.`,
    [...messages]
  );
} catch (e) {
  console.error(
    "Observed:",
    [...messages],
    errors,
    replies.filter(
      ({ type, payload }) =>
        [
          "error",
          "agent.create.response",
          "send_agent_message_response",
        ].includes(type) ||
        (type === "status" && payload.status !== "server_info")
    )
  );
  if (page)
    console.error((await page.locator("body").innerText()).slice(0, 1300));
  const log = join(dir, "logs/daemon.log");
  if (existsSync(log)) console.error(readFileSync(log, "utf8").slice(-5000));
  throw e;
} finally {
  try {
    if (process.env.PILSNER_SCREENSHOT && page) {
      await page.screenshot({ path: process.env.PILSNER_SCREENSHOT });
    }
  } finally {
    try {
      await desktop?.close();
      await browser?.close();
      if (started) cli("daemon", "stop");
    } finally {
      const record = join(dir, "runtime/worker.json");
      if (process.platform === "linux" && existsSync(record)) {
        try {
          const { pid } = JSON.parse(readFileSync(record));
          if (
            readFileSync(`/proc/${pid}/cmdline`, "utf8")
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
}
