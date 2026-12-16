import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ?? fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url
);
const { chromium, expect } = require("@playwright/test");

const root = mkdtempSync(join(tmpdir(), "pilsner-import-ui-"));
const home = join(root, "home");
const cwd = join(root, "checkout");
const endpointFile = join(home, "runtime/endpoint.json");
const primary = "fixture-import-primary";
const secondary = "fixture-import-secondary";
const shared = "fixture-import-shared";
for (const path of [home, cwd, join(root, "other")]) mkdirSync(path, { mode: 0o700 });
const provider = fileURLToPath(new URL("./test-support/import-session-provider.py", import.meta.url));
writeFileSync(join(home, "config.json"), JSON.stringify({
  listen: "127.0.0.1:0",
  providers: {
    ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(id => [id, { disabled: true }])),
    codex: {
      command: "/usr/bin/python3",
      args: ["-B", provider, root],
      probe: false,
      models: [{ id: "synthetic", label: "Synthetic Codex", isDefault: true }],
      defaultModel: "synthetic",
    },
  },
}), { mode: 0o600 });

const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd,
  env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir(), LANG: "C.UTF-8", TOKIO_WORKER_THREADS: "2" },
  encoding: "utf8",
  timeout: 45_000,
}));
const sent = [];
const received = [];
let browser, page, ticketsIssued = 0;
function snapshot() {
  return JSON.parse(readFileSync(endpointFile, "utf8"));
}
function collect(ws, event, output) {
  ws.on(event, ({ payload }) => {
    if (typeof payload !== "string" || !payload.startsWith("{")) return;
    // Only retain import messages. In particular, never retain a hello or ticket.
    const { message } = JSON.parse(payload);
    if (message && (
      message.type === "fetch_recent_provider_sessions_request" ||
      message.type === "fetch_recent_provider_sessions_response" ||
      message.type === "import_agent_request" ||
      (message.type === "status" && message.payload?.status === "agent_resumed")
    )) output.push(message);
  });
}

try {
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9][0-9]*$/);
  const base = "http://" + endpoint.listen;
  const project = cli("project", "create", cwd);
  assert.equal(project.root, cwd);
  const workspace = cli("workspace", "create", cwd, "--name", "Scoped import checkout");
  assert.equal(workspace.projectId, project.id);
  assert.equal(workspace.cwd, cwd);
  cli("workspace", "create", join(root, "other"), "--name", "Another checkout");
  const route = "/h/" + endpoint.serverId + "/workspace/" + workspace.id;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({
    viewport: { width: 1680, height: 1000 }, locale: "en-US", serviceWorkers: "block",
  });
  await context.route("**/*", req =>
    req.request().url().startsWith(base + "/") ? req.continue() : req.abort());
  await context.routeWebSocket("**", ws =>
    ws.url() === "ws://" + endpoint.listen + "/ws" ? ws.connectToServer() : ws.close());
  await context.exposeBinding("fixtureIssueDesktopTicket", ({ frame, page: source }, target) => {
    const current = snapshot();
    if (source !== page || frame !== page.mainFrame() || new URL(frame.url()).origin !== base ||
        target !== endpoint.listen || current.listen !== target || current.serverId !== endpoint.serverId) {
      return null;
    }
    // The trusted side uses the CLI's owner channel. Only a one-use daemon
    // ticket is returned to the renderer, just as in the packaged desktop.
    const { ticket } = cli("rpc", "desktop.ticket", "{}");
    assert.ok(typeof ticket === "string" && /^pdt1_[a-f0-9]{64}$/.test(ticket), "Expected a one-use desktop ticket");
    ticketsIssued += 1;
    return ticket;
  });
  await context.addInitScript(({ listen, origin }) => {
    if (location.origin !== origin || window !== window.top) return;
    window.__PASEO_INITIAL_DAEMON_CONNECTION__ = { listen };
    window.pilsnerLocalHost = {
      current: () => listen,
      onMove: () => {},
      ticket: target => window.fixtureIssueDesktopTicket(target),
    };
  }, { listen: endpoint.listen, origin: base });

  page = await context.newPage();
  page.on("websocket", ws => {
    collect(ws, "framesent", sent);
    collect(ws, "framereceived", received);
  });
  page.setDefaultTimeout(15_000);
  await page.goto(base);
  const entry = page.getByTestId("sidebar-workspace-row-" + endpoint.serverId + ":" + workspace.id)
    .filter({ visible: true });
  await expect(entry).toBeVisible({ timeout: 15_000 });
  await page.goto(base + route);
  const sheet = page.getByTestId("import-session-sheet");
  const row = id => sheet.getByTestId("import-session-session-codex-" + id);
  async function openPicker() {
    await page.getByRole("button", { name: "Workspace actions" }).filter({ visible: true }).click();
    const item = page.getByTestId("workspace-header-import-agent");
    await expect(item).toBeVisible();
    await item.click();
    await expect(sheet).toBeVisible();
    await expect(sheet.getByTestId("import-session-scope")).toHaveText("This workspace");
  }

  await openPicker();
  await expect(row(primary)).toBeVisible();
  await expect(row(secondary)).toBeVisible();
  await expect(row("fixture-other-directory")).toHaveCount(0);
  const discovery = sent.find(message =>
    message.type === "fetch_recent_provider_sessions_request" && message.cwd === cwd &&
    message.providers?.includes("codex"));
  assert.ok(discovery, "Picker did not send a Codex request scoped to the checkout");
  assert.equal(discovery.workspaceId, workspace.id);
  await expect.poll(() => received.some(message =>
    message.type === "fetch_recent_provider_sessions_response" &&
    message.payload.requestId === discovery.requestId)).toBe(true);

  await row(primary).click();
  await expect(sheet).toHaveCount(0, { timeout: 30_000 });
  const restore = sent.find(message => message.type === "import_agent_request");
  assert.ok(restore, "Picker did not submit the selected session");
  assert.equal(restore.providerId, "codex");
  assert.equal(restore.providerHandleId, primary);
  assert.equal(restore.cwd, cwd);
  assert.equal(restore.workspaceId, workspace.id);
  await expect.poll(() => received.some(message => message.payload.requestId === restore.requestId &&
    message.payload.status === "agent_resumed")).toBe(true);

  const user = page.getByTestId("user-message").filter({ visible: true });
  const assistant = page.getByTestId("assistant-message").filter({ visible: true });
  const expectTranscript = async () => {
    await expect(user).toContainText("Find the saved browser fixture");
    await expect(assistant).toContainText("The imported browser fixture is here.");
  };
  await expectTranscript();
  await page.reload();
  await expect(entry).toBeVisible();
  await expectTranscript();
  assert.ok(ticketsIssued >= 2, "Expected a fresh desktop ticket after reload");

  const before = sent.length;
  await openPicker();
  await expect(row(secondary)).toBeVisible();
  await expect(row(primary)).toHaveCount(0);
  await sheet.getByTestId("import-session-show-all").click();
  await expect(row("fixture-other-directory")).toBeVisible();
  assert.ok(sent.slice(before).some(message =>
    message.type === "fetch_recent_provider_sessions_request" && !message.cwd && !message.workspaceId &&
    message.providers?.includes("codex")), "Show all did not request host-wide Codex sessions");
  await expect(row("fixture-private")).toHaveCount(0);
  await expect(row(primary)).toHaveCount(0);
  await sheet.getByTestId("import-session-search").fill("Another local");
  await expect(row("fixture-other-directory")).toHaveCount(0);
  await expect(row(secondary)).toBeVisible();
  assert.ok(sent.slice(before).some(message => message.type === "fetch_recent_provider_sessions_request" &&
    message.cwd === cwd && message.providers?.includes("codex")), "Reload did not refresh scoped discovery");
  await sheet.getByRole("button", { name: "Close", exact: true }).click();
  await expect(sheet).toHaveCount(0);

  await page.getByTestId("sidebar-global-new-workspace").filter({ visible: true }).first().click();
  await expect(page).toHaveURL(/\/new(?:\?.*)?$/);
  const globalImport = page.getByTestId("new-workspace-import-session").filter({ visible: true });
  await expect(globalImport).toHaveAccessibleName("Import session");
  const globalStart = sent.length;
  await globalImport.click();
  await expect(sheet).toBeVisible();
  await expect(sheet.getByTestId("import-session-scope")).toContainText("Sessions on");
  // The global composer can reuse the host-wide list from Show all.
  await expect(row("fixture-other-directory")).toBeVisible();
  await expect(row(secondary)).toBeVisible();
  await row(secondary).click();
  await expect(sheet).toHaveCount(0, { timeout: 30_000 });
  const globalRestore = sent.slice(globalStart).find(message => message.type === "import_agent_request");
  assert.ok(globalRestore, "Global composer did not submit the selected session");
  assert.equal(globalRestore.providerId, "codex");
  assert.equal(globalRestore.providerHandleId, secondary);
  assert.equal(globalRestore.cwd, cwd);
  assert.equal(globalRestore.newWorkspace, true);
  assert.equal(globalRestore.workspaceId, undefined);
  const imported = () => received.find(message =>
    message.payload.requestId === globalRestore.requestId && message.payload.status === "agent_resumed"
  )?.payload.agent;
  await expect.poll(() => imported()?.workspaceId).toBeTruthy();
  const fresh = imported().workspaceId;
  assert.notEqual(fresh, workspace.id);
  const saved = cli("rpc", "workspace.get", JSON.stringify({ id: fresh }));
  assert.equal(saved.projectId, project.id);
  assert.equal(saved.cwd, cwd);
  await expect(page).toHaveURL(base + "/h/" + endpoint.serverId + "/workspace/" + fresh);
  await expect(entry).toBeVisible();
  await expect(page.getByTestId("sidebar-workspace-row-" + endpoint.serverId + ":" + fresh)
    .filter({ visible: true })).toBeVisible();
  await expect(user).toContainText("Find the new workspace fixture");
  await expect(assistant).toContainText("This transcript belongs to the new workspace.");

  // Both workspaces now have the same canonical directory. A directory alone
  // would be ambiguous; a cached listing must not silently choose the first one.
  const sharedStart = sent.length;
  await openPicker();
  await expect(row(shared)).toBeVisible();
  await expect(row(primary)).toHaveCount(0);
  await expect(row(secondary)).toHaveCount(0);
  assert.ok(sent.slice(sharedStart).some(message =>
    message.type === "fetch_recent_provider_sessions_request" &&
    message.cwd === cwd && message.workspaceId === fresh));
  await row(shared).click();
  await expect(sheet).toHaveCount(0, { timeout: 30_000 });
  const sharedRestore = sent.slice(sharedStart).find(message => message.type === "import_agent_request");
  assert.equal(sharedRestore?.workspaceId, fresh);
  assert.equal(sharedRestore.providerHandleId, shared);
  await expect.poll(() => received.find(message =>
    message.payload.requestId === sharedRestore.requestId && message.payload.status === "agent_resumed"
  )?.payload.agent.workspaceId).toBe(fresh);
  await expect(assistant).toContainText("This transcript is in the selected workspace.");

  const calls = readFileSync(join(root, "provider-calls"), "utf8").trim().split("\n").map(line => JSON.parse(line));
  assert.ok(calls.some(call => call.method === "thread/list" && call.params.cwd === cwd));
  assert.ok(calls.some(call => call.method === "thread/list" && !("cwd" in call.params)));
  assert.deepEqual(calls.filter(call => call.method === "thread/read" && call.params.includeTurns)
    .map(call => call.params.threadId), [primary, secondary, shared]);
  assert.ok(calls.every(call => ["initialize", "initialized", "thread/list", "thread/read"].includes(call.method)));
  console.log("PASS: scoped Codex picker, owner ticket, restored history, reload, filtering, new workspace, and shared-checkout placement; no new turn.");
} finally {
  try {
    if (browser) await browser.close();
  } finally {
    if (existsSync(endpointFile)) cli("daemon", "stop");
    rmSync(root, { recursive: true, force: true });
  }
}
