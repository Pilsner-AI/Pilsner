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
const root = mkdtempSync(join(tmpdir(), "pilsner-directory-sync-"));
const home = join(root, "home");
const project = join(root, "orchard-project");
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
    providers: Object.fromEntries(
      ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [
        id,
        { disabled: true },
      ])
    ),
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
const sent = [],
  replies = [],
  errors = [];
let started = false,
  browser,
  online = true;
const sockets = [];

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

async function connect(server, workspace) {
  const context = await browser.newContext({
    viewport: { width: 1680, height: 1000 },
    locale: "en-US",
    serviceWorkers: "block",
  });
  const page = await context.newPage();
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
  await page.routeWebSocket("**", (route) => {
    if (!online || route.url() !== "ws://" + server.listen + "/ws")
      return route.close();
    sockets.push(route);
    return route.connectToServer();
  });
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, bucket] of [
      ["framesent", sent],
      ["framereceived", replies],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) bucket.push({ page, message });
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
  await expect(
    page
      .getByTestId("sidebar-workspace-row-" + server.serverId + ":" + workspace)
      .filter({ visible: true })
  ).toBeVisible();
  return { context, page };
}

const workspaceRow = (page, host, id) =>
  page
    .getByTestId("sidebar-workspace-row-" + host.serverId + ":" + id)
    .filter({ visible: true });
const agentTab = (page, id) =>
  page.getByTestId("workspace-tab-agent_" + id).filter({ visible: true });
const addWorkspace = (name) => {
  const cwd = join(root, name);
  mkdirSync(cwd, { mode: 0o700 });
  return cli("workspace", "create", cwd);
};
const addAgent = (workspaceId, title) =>
  cli(
    "rpc",
    "agent.create",
    JSON.stringify({
      workspaceId,
      provider: "codex",
      title,
    })
  );
const collections = [
  {
    request: "fetch_workspaces_request",
    response: "fetch_workspaces_response",
    ids: (entries) => entries.map(({ id }) => id),
  },
  {
    request: "fetch_agents_request",
    response: "fetch_agents_response",
    ids: (entries) => entries.map(({ agent }) => agent.id),
  },
];

async function synchronized(page, requestStart, replyStart, collection, mode) {
  let match;
  await expect
    .poll(
      () => {
        const requests = sent
          .slice(requestStart)
          .filter(
            ({ page: client, message }) =>
              client === page &&
              message.type === collection.request &&
              message.sync !== undefined
          )
          .map(({ message }) => message);
        const received = replies
          .slice(replyStart)
          .filter(
            ({ page: client, message }) =>
              client === page && message.type === collection.response
          )
          .map(({ message }) => message);
        for (const response of received) {
          const request = requests.find(
            ({ requestId }) => requestId === response.payload.requestId
          );
          if (!request) continue;
          if (mode === "changes") {
            assert.equal(
              response.payload.sync?.mode,
              "changes",
              JSON.stringify(response.payload.sync)
            );
          }
          if (response.payload.sync?.mode === mode) {
            match = { request, payload: response.payload };
            return true;
          }
        }
        return false;
      },
      { timeout: 20_000 }
    )
    .toBe(true);
  return match;
}

try {
  const host = start();
  const seed = cli("workspace", "create", project);
  const removed = addWorkspace("offline-archived-workspace");
  const oldAgent = addAgent(seed.id, "Offline archived agent");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const { page } = await connect(host, seed.id);
  await workspaceRow(page, host, seed.id).click();
  await expect(workspaceRow(page, host, removed.id)).toBeVisible();
  await expect(agentTab(page, oldAgent.id)).toBeVisible();
  assert.ok(
    replies.some(
      ({ message }) =>
        message.type === "status" &&
        message.payload.features?.directorySync === true
    )
  );
  const initial = [];
  for (const collection of collections) {
    initial.push(await synchronized(page, 0, 0, collection, "snapshot"));
  }

  const observerCount = sockets.length;
  online = false;
  await sockets.at(-1).close({ code: 1012, reason: "Fixture disconnect" });
  const introduced = addWorkspace("offline-created-workspace");
  cli("workspace", "rename", seed.id, "Offline renamed workspace");
  cli("workspace", "archive", removed.id);
  const newAgent = addAgent(seed.id, "Offline created agent");
  cli("agent", "archive", oldAgent.id);
  assert.equal(sockets.length, observerCount);

  const requestStart = sent.length;
  const replyStart = replies.length;
  online = true;
  for (const [index, collection] of collections.entries()) {
    const { request, payload } = await synchronized(
      page,
      requestStart,
      replyStart,
      collection,
      "changes"
    );
    const { generation, headSeq } = initial[index].payload.sync;
    assert.equal(request.sync.generation, generation);
    assert.ok(request.sync.afterSeq >= headSeq);
    assert.equal(payload.sync.generation, generation);
    assert.ok(payload.sync.headSeq > request.sync.afterSeq);
    const ids = collection.ids(payload.entries);
    if (index === 0) {
      assert.ok(ids.includes(seed.id) && ids.includes(introduced.id));
      assert.ok(payload.sync.removals.some(({ id }) => id === removed.id));
    } else {
      assert.ok(ids.includes(newAgent.id));
      assert.ok(payload.sync.removals.some(({ id }) => id === oldAgent.id));
    }
  }
  await expect(workspaceRow(page, host, seed.id)).toContainText(
    "Offline renamed workspace"
  );
  await expect(workspaceRow(page, host, introduced.id)).toBeVisible();
  await expect(workspaceRow(page, host, removed.id)).toHaveCount(0);
  await expect(agentTab(page, newAgent.id)).toBeVisible();
  await expect(agentTab(page, oldAgent.id)).toHaveCount(0);
  assert.deepEqual(errors, []);
  console.log(
    "PASS: production Chromium reconciled sequenced workspace and agent changes and removals after an offline interval."
  );
} catch (error) {
  const directoryTypes = new Set(
    collections.flatMap(({ request, response }) => [request, response])
  );
  console.error(
    "Directory requests:",
    sent
      .map(({ message }) => message)
      .filter(({ type }) => directoryTypes.has(type))
      .slice(-12)
  );
  console.error(
    "Directory responses:",
    replies
      .map(({ message }) => message)
      .filter(({ type }) => directoryTypes.has(type))
      .slice(-12)
      .map(({ type, payload }) => ({
        type,
        requestId: payload.requestId,
        sync: payload.sync,
        count: payload.entries?.length,
      }))
  );
  for (const context of browser?.contexts() ?? []) {
    for (const page of context.pages()) {
      if (!page.isClosed())
        console.error((await page.locator("body").innerText()).slice(0, 1500));
    }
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
