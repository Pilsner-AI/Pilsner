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
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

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
  new URL("../../../tests/rewind_provider.py", import.meta.url)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-rewind-browser-"));
const home = join(root, "host");
const tools = join(home, "bin");
const project = join(root, "Rewind fixture");
const keep = "Keep the orchard plan";
const retire = "Discard the watering plan";
const stale = "Discard the pruning plan";
const follow = "Continue the orchard plan now";
const holdCompaction = join(home, "hold-compaction");
mkdirSync(home, { mode: 0o700 });
mkdirSync(tools);
mkdirSync(project);
symlinkSync(
  process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
  join(tools, "python3")
);
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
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
          { id: "rewind-fixture", label: "Fixture model", isDefault: true },
        ],
        defaultModel: "rewind-fixture",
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
const json = (file) => JSON.parse(readFileSync(join(home, file), "utf8"));
const messages = (file) => {
  const path = join(home, file);
  return existsSync(path)
    ? readFileSync(path, "utf8").trim().split("\n").map(JSON.parse)
    : [];
};
const frames = [];
const requests = [];
const errors = [];
let started = false;
let browser;
let page;
const viewport = { width: 1440, height: 900 };

async function openFixturePage(context, endpoint) {
  const { page } = await desktopOwner(
    context,
    endpoint,
    () => json("runtime/endpoint.json"),
    cli
  );
  page.setDefaultTimeout(8_000);
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, log] of [
      ["framereceived", frames],
      ["framesent", requests],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) log.push(message);
        }
      });
    }
  });
  return page;
}

const messageRow = (page, text) =>
  page.getByTestId("user-message").filter({ hasText: text });
const reply = (page, text) =>
  page.getByText("Fixture response: " + text, { exact: true });
const composer = (page) =>
  page.getByRole("textbox", { name: "Message agent..." }).first();
const compacting = (page) => page.getByText("Compacting...", { exact: true });
const compacted = (page) =>
  page.getByText("Context compacted", { exact: true });
const submit = async (page, text) => {
  await composer(page).fill(text);
  await composer(page).press("Enter");
  await expect(reply(page, text)).toBeVisible({ timeout: 15_000 });
};

async function frameWhere(predicate, after = 0) {
  await expect
    .poll(() => frames.slice(after).some(predicate), { timeout: 15_000 })
    .toBe(true);
  return frames.slice(after).find(predicate);
}

async function connectWorkspace(page, listen) {
  await page.goto("http://" + listen);
  const row = page
    .locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Rewind fixture", visible: true })
    .first();
  const skip = page.getByText("Skip setup", { exact: true });
  await expect(row.or(skip).first()).toBeVisible();
  if (await skip.isVisible()) await skip.click();
  await row.click();
}

try {
  cli("daemon", "start", "--web", www);
  started = true;
  const workspace = cli(
    "workspace",
    "create",
    project,
    "--name",
    "Rewind fixture"
  );
  const endpoint = json("runtime/endpoint.json");
  const { listen } = endpoint;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const browserOptions = { viewport, locale: "en-US", serviceWorkers: "block" };
  const context = await browser.newContext(browserOptions);
  page = await openFixturePage(context, endpoint);

  await connectWorkspace(page, listen);
  await page.waitForURL((url) => url.pathname.includes(workspace.id));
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

  // Pause the fixture between the native start and completion notifications.
  writeFileSync(holdCompaction, "");
  await composer(page).fill(keep);
  await composer(page).press("Enter");
  await expect(compacting(page)).toBeVisible();
  await expect(compacted(page)).toHaveCount(0);
  rmSync(holdCompaction);
  await expect(reply(page, keep)).toBeVisible({ timeout: 15_000 });
  const [created] = cli("agent", "list");
  const agent = created.id;
  cli("wait", agent);
  await expect(compacting(page)).toHaveCount(0);
  await expect(compacted(page)).toHaveCount(1);
  await submit(page, retire);
  cli("wait", agent);
  await submit(page, stale);
  cli("wait", agent);
  const target = await frameWhere(
    ({ type, payload }) =>
      type === "agent_stream" &&
      payload.agentId === agent &&
      payload.event?.item?.text === retire
  );
  const { epoch, seq: targetSeq } = target.payload;
  assert.equal(typeof epoch, "string");
  assert.equal(target.payload.event.item.messageId, "prompt:" + targetSeq);
  const initialNative = json("native-history.json");
  assert.equal(initialNative["fixture-source"].length, 3);

  const row = messageRow(page, retire);
  await row.locator('[data-message-text="true"]').hover();
  await row.getByTestId("rewind-menu-trigger").click();
  await expect(page.getByTestId("rewind-menu-files")).toHaveCount(0);
  await expect(page.getByTestId("rewind-menu-both")).toHaveCount(0);
  const before = frames.length;
  await page.getByTestId("rewind-menu-conversation").click();
  const result = await frameWhere(
    ({ type }) => type === "agent.rewind.response",
    before
  );
  const request = requests.find(
    (entry) => entry.type === "agent.rewind.request"
  );
  assert.ok(request);
  assert.equal(request.messageId, "prompt:" + targetSeq);
  assert.equal(request.mode, "conversation");
  assert.deepEqual(result.payload, {
    requestId: request.requestId,
    agentId: agent,
    ok: true,
    error: null,
  });
  const retirement = await frameWhere(
    ({ type, payload }) =>
      type === "agent.timeline.rewind" && payload.agentId === agent,
    before
  );
  assert.equal(retirement.payload.epoch, epoch);
  assert.equal(retirement.payload.retireFromSeq, targetSeq);
  const suffix = frames.find(
    ({ type, payload }) =>
      type === "agent_stream" &&
      payload.agentId === agent &&
      payload.event?.item?.text === stale
  );
  assert.ok(suffix);
  assert.ok(retirement.payload.seq > suffix.payload.seq);
  assert.equal(
    frames
      .slice(before)
      .some(({ type }) => type === "agent.timeline.replacement"),
    false
  );
  await expect(composer(page)).toHaveValue(retire);
  await expect(messageRow(page, keep)).toHaveCount(1);
  await expect(messageRow(page, retire)).toHaveCount(0);
  await expect(messageRow(page, stale)).toHaveCount(0);
  await expect(reply(page, retire)).toHaveCount(0);
  await expect(reply(page, stale)).toHaveCount(0);

  const rewoundNative = json("native-history.json");
  assert.deepEqual(
    rewoundNative["fixture-source"],
    initialNative["fixture-source"]
  );
  assert.deepEqual(
    rewoundNative["fixture-rewound"],
    initialNative["fixture-source"].slice(0, 1)
  );
  assert.deepEqual(
    messages("native-events.jsonl").filter(({ method }) =>
      ["thread/fork", "thread/rollback"].includes(method)
    ),
    [
      {
        method: "thread/fork",
        thread: "fixture-source",
        fork: "fixture-rewound",
      },
      { method: "thread/rollback", thread: "fixture-rewound", count: 2 },
    ]
  );

  // Replay the persisted timeline in a fresh browser after replacing the daemon.
  await context.close();
  cli("daemon", "stop");
  started = false;
  cli("daemon", "start", "--web", www);
  started = true;
  const recoveredEndpoint = json("runtime/endpoint.json");
  assert.notEqual(recoveredEndpoint.pid, endpoint.pid);
  assert.equal(recoveredEndpoint.serverId, endpoint.serverId);
  const replay = await browser.newContext(browserOptions);
  const replayFrom = frames.length;
  page = await openFixturePage(replay, recoveredEndpoint);
  await connectWorkspace(page, recoveredEndpoint.listen);
  const canonical = await frameWhere(
    ({ type, payload }) =>
      type === "fetch_agent_timeline_response" &&
      payload.agentId === agent &&
      payload.projection === "canonical" &&
      payload.entries?.some(({ item }) => item.text === keep),
    replayFrom
  );
  assert.equal(canonical.payload.epoch, epoch);
  assert.ok(
    canonical.payload.entries.every(
      ({ item }) =>
        ![
          retire,
          stale,
          "Fixture response: " + retire,
          "Fixture response: " + stale,
        ].includes(item.text)
    )
  );
  assert.deepEqual(
    canonical.payload.retirements?.map(({ seq, retireFromSeq }) => ({
      seq,
      retireFromSeq,
    })),
    [{ seq: retirement.payload.seq, retireFromSeq: targetSeq }]
  );
  await expect(reply(page, keep)).toBeVisible();
  await expect(compacting(page)).toHaveCount(0);
  await expect(compacted(page)).toHaveCount(1);
  await expect(messageRow(page, retire)).toHaveCount(0);
  await expect(messageRow(page, stale)).toHaveCount(0);

  await submit(page, follow);
  cli("wait", agent);
  const continued = await frameWhere(
    ({ type, payload }) =>
      type === "agent_stream" &&
      payload.agentId === agent &&
      payload.event?.item?.text === follow,
    replayFrom
  );
  assert.equal(continued.payload.epoch, epoch);
  assert.ok(continued.payload.seq > retirement.payload.seq);
  assert.deepEqual(
    cli("agent", "list").map(({ id }) => id),
    [agent]
  );
  const final = json("native-history.json");
  assert.deepEqual(final["fixture-source"], initialNative["fixture-source"]);
  assert.equal(final["fixture-rewound"].length, 2);
  assert.deepEqual(
    messages("native-events.jsonl")
      .filter(({ method }) => method === "turn/start")
      .at(-1),
    {
      method: "turn/start",
      thread: "fixture-rewound",
      prompt: follow,
      turn: "fixture-rewound-2",
    }
  );
  await expect(messageRow(page, follow)).toHaveCount(1);
  await expect(messageRow(page, retire)).toHaveCount(0);
  await expect(messageRow(page, stale)).toHaveCount(0);
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium replayed one Codex compaction marker and the rewound timeline after daemon restart, then continued on the verified native fork."
  );
} catch (error) {
  console.error(
    "Rewind requests:",
    requests.filter(({ type }) => type.includes("rewind"))
  );
  console.error(
    "Rewind events:",
    frames.filter(
      ({ type }) => type.includes("rewind") || type.includes("replacement")
    )
  );
  console.error(
    "Timeline requests:",
    requests.filter(({ type }) => type.includes("timeline")).slice(-8)
  );
  console.error(
    "Timeline responses:",
    frames
      .filter(({ type }) => type === "fetch_agent_timeline_response")
      .slice(-8)
      .map(({ payload }) => ({
        agentId: payload.agentId,
        projection: payload.projection,
        direction: payload.direction,
        error: payload.error,
        texts: payload.entries?.map(({ item }) => item.text),
      }))
  );
  console.error("Native events:", messages("native-events.jsonl"));
  if (page && !page.isClosed())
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
        const { pid } = json("runtime/worker.json");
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
