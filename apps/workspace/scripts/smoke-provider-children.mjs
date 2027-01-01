// Exercise the production browser against a real Rust host and a synthetic Codex peer.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const binary = resolve(process.argv[2]);
const fixture = resolve(process.env.PILSNER_CHILD_FIXTURE ??
  fileURLToPath(new URL("../../../tests/provider_children_fixture.py", import.meta.url)));
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const { chromium } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");

const root = mkdtempSync(join(tmpdir(), "pilsner-browser-child-"));
const home = join(root, "home");
const checkout = join(root, "Child Orchard");
const endpoint = join(home, "runtime/endpoint.json");
const password = randomUUID();
const environment = {
  PATH: "/usr/bin:/bin",
  HOME: home,
  TMPDIR: root,
  LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout,
  timeout: 30000,
  env: environment,
  encoding: "utf8",
}));
const firstTitle = "Codex subagent 1";
const secondTitle = "Codex subagent 2";
const children = ["Child-alpha", "Child-beta", "Child-gamma"];
let browser, page;
const pageErrors = [];
const unexpectedRequests = [];
const childFrames = [];
let phase = "starting the fixture";

try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout);
  writeFileSync(join(home, "password"), password, { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "password"),
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      codex: {
        command: "/usr/bin/python3",
        args: ["-B", fixture],
        probe: false,
        models: [{ id: "fixture", label: "Fixture model", isDefault: true }],
        defaultModel: "fixture",
      },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const { listen, serverId } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const origin = `http://${listen}`;
  const { id: workspaceId } = cli("workspace", "create", checkout);
  const { id: parentId } = cli("rpc", "agent.create", JSON.stringify({
    workspaceId, provider: "codex", title: "Child fixture parent",
  }));

  phase = "connecting Chromium to the Rust daemon";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  page = await browser.newPage({ viewport: { width: 1440, height: 900 }, locale: "en-US" });
  page.setDefaultTimeout(15000);
  page.on("pageerror", error => pageErrors.push(error.message));
  await page.route("**/*", route => {
    if (new URL(route.request().url()).origin === origin) return route.continue();
    unexpectedRequests.push(new URL(route.request().url()).origin);
    return route.abort();
  });
  const port = listen.split(":").at(-1);
  await page.routeWebSocket("**", socket => {
    const { hostname, port: targetPort, pathname } = new URL(socket.url());
    if (["127.0.0.1", "localhost"].includes(hostname)) {
      if (targetPort === port && pathname === "/ws") return socket.connectToServer();
    } else {
      unexpectedRequests.push(new URL(socket.url()).origin);
    }
    return socket.close();
  });
  page.on("websocket", socket => {
    for (const event of ["framesent", "framereceived"]) {
      socket.on(event, ({ payload }) => {
        if (typeof payload !== "string" || !payload.startsWith("{")) return;
        const message = JSON.parse(payload).message;
        if (message?.type.startsWith("agent.provider_subagents.")) {
          childFrames.push([event, message.type, message.payload ?? message]);
        }
      });
    }
  });
  await page.goto(origin);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  await page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Child Orchard", visible: true }).first().waitFor();
  const parentUrl = `${origin}/h/${serverId}/agent/${parentId}`;
  await page.goto(parentUrl);
  await page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first().waitFor();

  const text = value => page.getByText(value, { exact: true }).filter({ visible: true });
  const noText = async values => {
    const visible = await page.locator("body").innerText();
    for (const value of values) assert.ok(!visible.includes(value), `Unexpected transcript text: ${value}`);
  };
  const header = () => page.getByTestId("subagents-track-header").filter({ visible: true }).first();
  const rows = () => page.locator('[data-testid^="subagents-track-row-"]')
    .filter({ visible: true })
    .and(page.locator(':not([data-testid^="subagents-track-row-meta-"]):not([data-testid^="subagents-track-row-facts-"])'));
  const row = title => rows().filter({ has: text(title) });
  const openTrack = async () => {
    if ((await header().getAttribute("aria-expanded")) !== "true") await header().click();
    await row(firstTitle).waitFor();
    await row(secondTitle).waitFor();
    assert.equal(await rows().count(), 2);
  };

  phase = "observing children appear alongside the parent transcript";
  cli("agent", "send", parentId, "--no-wait", "Discover children");
  await text("Parent-only").first().waitFor();
  await noText([...children, "Other-child-only"]);
  await openTrack();

  phase = "opening the two independent provider histories";
  const live = new Map(childFrames.flatMap(([, type, body]) =>
    type === "agent.provider_subagents.update" && body.subagent?.parentAgentId === parentId
      ? [[body.subagent.title, body.subagent.id]]
      : []));
  assert.deepEqual([...live.keys()].sort(), [firstTitle, secondTitle]);
  assert.notEqual(live.get(firstTitle), live.get(secondTitle));

  // Live updates can render the child before the history round trip finishes.
  const fetchResult = async (id, start) => {
    const deadline = performance.now() + 15_000;
    while (performance.now() < deadline) {
      const frames = childFrames.slice(start).filter(([, , body]) =>
        body.parentAgentId === parentId && body.subagentId === id);
      const request = frames.find(([event, type]) =>
        event === "framesent" && type === "agent.provider_subagents.timeline.get.request")?.[2];
      if (request?.requestId) {
        const response = frames.find(([event, type, body]) =>
          event === "framereceived" && type === "agent.provider_subagents.timeline.get.response" &&
          body.requestId === request.requestId);
        if (response) return response[2];
      }
      await delay(25);
    }
    assert.fail(`Opening ${id} should fetch its history from the daemon`);
  };

  const history = async (title, expected, excluded) => {
    const id = live.get(title);
    assert.equal(await row(title).getAttribute("data-testid"), `subagents-track-row-${id}`);
    const frameStart = childFrames.length;
    await row(title).click();
    // The renderer can group adjacent assistant messages in the same transcript block.
    await page.waitForFunction(values => {
      const transcript = document.body.innerText;
      let offset = 0;
      for (const value of values) {
        const match = transcript.indexOf(value, offset);
        if (match === -1) return false;
        offset = match + value.length;
      }
      return true;
    }, expected);
    await noText(excluded);
    const body = await fetchResult(id, frameStart);
    assert.equal(body.projection, "projected");
    assert.equal(body.error, null);
    assert.deepEqual(body.rows.flatMap(({ item }) => item.text == null ? [] : [item.text]), expected);
  };
  await history(firstTitle, children, ["Parent-only", "Other-child-only"]);
  await page.goto(parentUrl);
  await text("Parent-only").first().waitFor();
  await noText([...children, "Other-child-only"]);
  await openTrack();
  await history(secondTitle, ["Other-child-only"], ["Parent-only", ...children]);

  phase = "reloading the parent and reopening persisted child history";
  await page.goto(parentUrl);
  await page.reload();
  await text("Parent-only").first().waitFor();
  await noText([...children, "Other-child-only"]);
  await openTrack();
  await history(firstTitle, children, ["Parent-only", "Other-child-only"]);
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(unexpectedRequests, []);
  console.log("PASS: Chromium discovered two named Codex children live, opened separate projected histories, and recovered them after reloading the parent.");
} catch (error) {
  console.error("Phase:", phase);
  console.error("Browser diagnostics:", {
    pageErrors,
    unexpectedRequests,
    childFrames: childFrames.slice(-12),
    text: (await page?.locator("body").innerText({ timeout: 1000 }).catch(() => ""))?.slice(0, 1600),
  });
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpoint)) cli("daemon", "stop");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
