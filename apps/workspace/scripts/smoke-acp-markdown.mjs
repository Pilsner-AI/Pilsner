// Check the production Markdown view using Pilsner's bundled ACP adapter.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ?? fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const root = mkdtempSync(join(tmpdir(), "pilsner-acp-markdown-"));
const home = join(root, "home");
const endpointFile = join(home, "runtime/endpoint.json");
const peer = join(root, "peer.py");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const alias = "acp-markdown-fixture";
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 45_000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: root, TMPDIR: root, LANG: "C.UTF-8", TOKIO_WORKER_THREADS: "2",
    GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" },
}));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const chunks = ["**Current tem", "perature**: 25", "\u00b0C. Read [Paseo", " docs](https://example.com", "/docs)."];
const sentence = "Current temperature: 25\u00b0C. Read Paseo docs.";
const provider = String.raw`
import json, os, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
session = "fixture-" + os.environ["PILSNER_AGENT_ID"]
chunks = json.loads((root / "chunks.json").read_text())
seen = set()

def emit(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def gate(label, stage):
    marker = root / (label + "." + stage)
    deadline = time.monotonic() + 45
    while not marker.exists():
        if time.monotonic() > deadline:
            raise RuntimeError("ACP fixture gate timed out")
        time.sleep(0.025)

for raw in sys.stdin:
    request = json.loads(raw)
    method, params, ident = request["method"], request.get("params", {}), request.get("id")
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {
            "loadSession": True, "sessionCapabilities": {"close": {}},
        }}
    elif method == "session/new":
        assert params["cwd"] == os.getcwd() and params["mcpServers"] == []
        result = {"sessionId": session}
    elif method in ("session/load", "session/close"):
        assert params["sessionId"] == session
        result = {}
    elif method == "session/prompt":
        assert params["sessionId"] == session
        label = "".join(item["text"] for item in params["prompt"])
        assert label in ("desktop-1", "desktop-2", "narrow-1", "narrow-2") and label not in seen
        seen.add(label)
        for index, text in enumerate(chunks):
            if index == 2:
                gate(label, "finish")
            emit(method="session/update", params={
                "sessionId": session,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}},
            })
        gate(label, "end")
        result = {"stopReason": "end_turn"}
    else:
        raise RuntimeError("Unexpected ACP fixture method: " + method)
    emit(id=ident, result=result)
`;

let browser;
let phase = "starting fixture";
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(peer, provider, { mode: 0o600 });
  writeFileSync(join(root, "chunks.json"), JSON.stringify(chunks), { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
      [alias]: { adapter: "hoplite", command: "/usr/bin/python3", args: ["-B", peer, root],
        probe: false, timeoutSeconds: 180 },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const origin = "http://" + endpoint.listen;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  for (const [label, width] of [["desktop", 1100], ["narrow", 390]]) {
    phase = label + ": opening fixture workspace";
    const workspaceName = "ACP Markdown " + label;
    const workspace = join(root, workspaceName);
    mkdirSync(workspace);
    const { id: workspaceId } = cli("workspace", "create", workspace);
    const { id: agentId } = rpc("agent.create", { workspaceId, provider: alias, title: "ACP Markdown" });
    const context = await browser.newContext({
      viewport: { width, height: 844 }, locale: "en-US", serviceWorkers: "block",
    });
    try {
      const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
      const errors = [];
      page.on("pageerror", error => errors.push(error.name));
      page.setDefaultTimeout(15_000);
      await page.goto(origin);
      if (label === "narrow") await page.getByRole("button", { name: "Open menu", exact: true }).click();
      await page.locator('[data-testid^="sidebar-workspace-row-"]')
        .filter({ hasText: workspaceName, visible: true }).click({ timeout: 20_000 });
      await page.waitForURL(url => url.pathname.includes(workspaceId));
      const intent = encodeURIComponent("agent:" + agentId);
      await page.goto(origin + "/h/" + endpoint.serverId + "/workspace/" + workspaceId + "?open=" + intent);
      await page.waitForURL(url => url.pathname.includes(workspaceId) && !url.searchParams.has("open"));
      await expect(page.getByRole("textbox", { name: "Message agent..." })
        .filter({ visible: true }).first()).toBeVisible();
      assert.ok(ticketCount() > 0, "Chromium did not authenticate with a local owner ticket");
      const messages = page.getByTestId("assistant-message");
      await expect(messages).toHaveCount(0);
      const exact = async count => {
        await expect(messages).toHaveCount(count);
        for (let index = 0; index < count; index++) {
          const message = messages.nth(index);
          await expect(message).toHaveText(sentence);
          await expect(message.getByRole("link", { name: "Paseo docs", exact: true }).and(message.locator("a")))
            .toHaveAttribute("href", "https://example.com/docs");
          await expect(message.locator("strong")).toHaveText("Current temperature");
        }
      };
      const advance = (turn, step) => writeFileSync(join(root, turn + "." + step), "", { flag: "wx", mode: 0o600 });
      for (const number of [1, 2]) {
        const turn = label + "-" + number;
        phase = turn + ": waiting for partial ACP Markdown";
        cli("agent", "send", agentId, "--no-wait", turn);
        await expect(messages).toHaveCount(number);
        await expect(messages.last()).toHaveText("Current temperature: 25");
        await expect(messages.last().getByRole("link")).toHaveCount(0);
        assert.equal(rpc("agent.get", { id: agentId }).status, "running");
        phase = turn + ": checking completed Markdown before ACP end_turn";
        advance(turn, "finish");
        await exact(number);
        assert.equal(rpc("agent.get", { id: agentId }).status, "running");
        advance(turn, "end");
        assert.equal(cli("wait", agentId)["status"], "idle");
        await exact(number);
      }
      phase = label + ": reloading both distinct turns";
      await page.reload({ waitUntil: "domcontentloaded" });
      await exact(2);
      assert.deepEqual(errors, []);
      console.log("PASS: " + width + "px Chromium rendered two separate ACP Markdown turns across reload");
    } finally {
      await context.close();
    }
  }
} catch (error) {
  console.error("Phase:", phase);
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    try {
      if (existsSync(endpointFile)) cli("daemon", "stop", "--timeout", "40");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  }
}
