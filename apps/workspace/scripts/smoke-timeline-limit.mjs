// Verify oversized whole-turn recovery in the production web app and Rust daemon.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const strict = process.env.PILSNER_EXPECT_STRICT_TIMELINE_LIMIT === "1";

const root = mkdtempSync(join(tmpdir(), "pilsner-timeline-limit-"));
const home = join(root, "home");
const checkout = join(root, "checkout");
const endpointFile = join(home, "runtime/endpoint.json");
const peer = join(root, "peer.py");
const environment = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env: environment, encoding: "utf8", timeout: 55_000,
}));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const oldPrompt = "Oversized fixture prompt";
const tail = "Recovered bounded tail.";
const prompt = "Continue the fixture";
const reply = "New fixture response.";
const rejection = "Whole-turn timeline exceeds the row limit.";
const provider = String.raw`
import json, sys, uuid
thread = "fixture-thread"
def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)
for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    if method == "initialized":
        continue
    if method == "initialize":
        emit(id=request["id"], result={"userAgent": "codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        thread = request.get("params", {}).get("threadId", thread)
        emit(id=request["id"], result={"thread": {"id": thread}})
    elif method == "turn/start":
        turn = uuid.uuid4().hex
        emit(id=request["id"], result={"turn": {"id": turn}})
        emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
        emit(method="item/agentMessage/delta", params={
            "threadId": thread, "turnId": turn, "itemId": "reply", "delta": "New fixture response.",
        })
        emit(method="turn/completed", params={
            "threadId": thread, "turn": {"id": turn, "status": "completed"},
        })
    else:
        raise AssertionError(method)
`;
const seed = String.raw`
import json, sqlite3, sys
db, agent, prompt, reply = sys.argv[1:]
rows = [(agent, 1, "user_message", json.dumps({"text": prompt}))]
# Hidden native rows count towards the expansion limit without rendering
# thousands of UI components or depending on provider batching or throttling.
rows.extend((agent, i, "native", "{}") for i in range(2, 4202))
rows.append((agent, 4202, "assistant_message", json.dumps({"text": reply})))
rows.append((agent, 4203, "completed", "{}"))
with sqlite3.connect(db) as connection:
    assert connection.execute("SELECT status FROM agents WHERE id=?", (agent,)).fetchone() == ("idle",)
    connection.executemany("INSERT INTO timeline(agent_id,seq,kind,data) VALUES (?,?,?,?)", rows)
`;

let browser;
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(peer, provider, { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(name =>
        [name, { disabled: true, probe: false }])),
      codex: { command: "/usr/bin/python3", args: ["-B", peer], probe: false,
        models: [{ id: "limit-fixture", label: "Fixture model", isDefault: true }], defaultModel: "limit-fixture" },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const { id: workspaceId } = cli("workspace", "create", checkout, "--name", "Timeline limit fixture");
  const { id: agentId } = rpc("agent.create", { workspaceId, provider: "codex", title: "Long fixture turn" });
  cli("daemon", "stop");
  execFileSync("/usr/bin/python3", ["-I", "-B", "-c", seed, join(home, "data/pilsner.db"),
    agentId, oldPrompt, tail], { env: environment, timeout: 15_000 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 960 }, locale: "en-US",
    serviceWorkers: "block" });
  const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
  const warnings = [];
  const pageErrors = [];
  page.on("pageerror", error => pageErrors.push(error.name));
  page.on("console", message => {
    if (message.type() === "warning" && message.text().includes("[Timeline] Whole-turn limit reached")) {
      warnings.push("bounded");
    }
  });
  // Retain only timeline facts, never capture authentication or prompt frames.
  await page.addInitScript(({ wsUrl, agentId }) => {
    window.limitProbe = { pages: [], requests: [] };
    const NativeWebSocket = window.WebSocket;
    window.WebSocket = class extends NativeWebSocket {
      constructor(...args) {
        super(...args);
        if (this.url !== wsUrl) return;
        this.addEventListener("message", ({ data }) => {
          if (typeof data !== "string" || !data.includes('"fetch_agent_timeline_response"')) return;
          const { message } = JSON.parse(data);
          const payload = message?.payload;
          if (message?.type !== "fetch_agent_timeline_response" || payload?.agentId !== agentId) return;
          window.limitProbe.pages.push({ error: payload.error, hasOlder: payload.hasOlder,
            seq: payload.endCursor?.seq, entries: payload.entries.length });
        });
      }
      send(data) {
        if (this.url === wsUrl && typeof data === "string" && data.includes('"fetch_agent_timeline_request"')) {
          const { message } = JSON.parse(data);
          if (message?.type === "fetch_agent_timeline_request" && message.agentId === agentId) {
            window.limitProbe.requests.push({ whole: message.wholeTurns === true, limit: message.limit });
          }
        }
        return super.send(data);
      }
    };
  }, { wsUrl: "ws://" + endpoint.listen + "/ws", agentId });

  const route = "http://" + endpoint.listen + "/h/" + endpoint.serverId +
    "/workspace/" + workspaceId + "?open=" + encodeURIComponent("agent:" + agentId);
  await page.goto("http://" + endpoint.listen);
  const workspace = page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Timeline limit fixture", visible: true });
  await workspace.click({ timeout: 20_000 });
  await page.goto(route);
  assert.ok(ticketCount() > 0);
  const probe = () => page.evaluate(() => window.limitProbe);
  await expect.poll(async () => (await probe()).pages.some(row => row.error === rejection),
    { timeout: 20_000 }).toBe(true);
  const assistant = page.getByTestId("assistant-message").filter({ visible: true });
  const text = value => assistant.getByText(value, { exact: true });
  if (strict) {
    await expect(page.getByText(/Whole-turn timeline exceeds the row limit/).first()).toBeVisible();
    assert.ok((await probe()).requests.every(row => row.whole));
    await expect(text(tail)).toHaveCount(0);
    console.log("PASS: strict Chromium build shows the original daemon rejection.");
  } else {
    await expect(text(tail)).toHaveCount(1, { timeout: 20_000 });
    await expect(page.getByText(oldPrompt, { exact: true })).toHaveCount(0);
    const bounded = await probe();
    assert.ok(bounded.requests.some(row => !row.whole && row.limit <= 40));
    assert.ok(bounded.pages.some(row => row.error === null && row.hasOlder && row.seq === 4203));
    assert.ok(warnings.length > 0);
    const composer = page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first();
    await composer.fill(prompt);
    await composer.press("Enter");
    await expect(text(reply)).toHaveCount(1, { timeout: 20_000 });
    assert.equal(cli("wait", agentId).status, "idle");
    await page.reload();
    await expect(text(reply)).toHaveCount(1, { timeout: 20_000 });
    await expect(page.getByText(prompt, { exact: true })).toHaveCount(1);
    assert.deepEqual(pageErrors, []);
    console.log("PASS: Chromium recovered an oversized Rust timeline and a later reply survived reload.");
  }
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) cli("daemon", "stop");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
