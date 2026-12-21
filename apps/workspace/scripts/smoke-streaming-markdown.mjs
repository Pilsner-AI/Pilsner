// Check the production Markdown renderer against real, gated provider deltas.
import { desktopOwner } from "./test-support/desktop-owner.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the integrated Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the production workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");

const root = mkdtempSync(join(tmpdir(), "pilsner-streaming-markdown-"));
const home = join(root, "home");
const checkout = join(root, "Markdown fixture");
const endpointFile = join(home, "runtime/endpoint.json");
const peer = join(root, "peer.py");
const environment = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env: environment, encoding: "utf8", timeout: 30_000,
}));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const widths = [["desktop", 1440, 960], ["narrow", 390, 844]];
const intro = "The sample starts here.";
const outro = "The sample has ended outside the code fence.";
const lines = Array.from({ length: 96 }, (_, i) =>
  `let value_${String(i).padStart(3, "0")} = "caf\u00e9 \u{1f331} ${i}";`);
const source = lines.join("\n");
const boldText = "Bold fixture text";
const linkText = "Fixture documentation";
const linkUrl = "https://example.invalid/documentation";
const chunks = [
  "**Bold fixture",
  " text**\n\n" + intro + "\n\n```rust\n" + lines.slice(0, 48).join("\n") + "\n",
  lines.slice(48).join("\n") + "\n",
  "```\n\n" + outro + "\n\n[" + linkText + "](https://example.invalid/doc",
  "umentation). Done.\n",
];
assert.ok(source.length > 2000);
const provider = String.raw`
import json, pathlib, sys, time, uuid
root = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ["app-server"]
session = "markdown-" + uuid.uuid4().hex
chunks = json.loads((root / "chunks.json").read_text())

def emit(**frame):
    print(json.dumps({"jsonrpc":"2.0", **frame}), flush=True)

def gate(label, step):
    deadline = time.monotonic() + 60
    while not (root / (label + "." + str(step))).exists():
        if time.monotonic() > deadline:
            raise RuntimeError("Markdown fixture gate timed out")
        time.sleep(.025)

for raw in sys.stdin:
    request = json.loads(raw)
    method = request.get("method")
    if method == "initialized":
        continue
    req = request["id"]
    if method == "initialize":
        emit(id=req, result={"userAgent":"codex/0.159.0"})
    elif method in ("thread/start", "thread/resume"):
        session = request.get("params", {}).get("threadId", session)
        emit(id=req, result={"thread":{"id":session}})
    elif method == "turn/start":
        params = request["params"]
        label = "".join(part["text"] for part in params["input"])
        assert label in ("desktop", "narrow", "seed") and params["threadId"] == session
        turn = "fixture-" + label
        emit(id=req, result={"turn":{"id":turn}})
        emit(method="turn/started", params={"threadId":session, "turn":{"id":turn}})
        if label == "seed":
            emit(method="item/agentMessage/delta", params={"threadId":session,"turnId":turn,"delta":"Markdown fixture ready."})
        else:
            for step, chunk in enumerate(chunks):
                if step:
                    gate(label, step)
                emit(method="item/agentMessage/delta", params={"threadId":session,"turnId":turn,"delta":chunk})
            gate(label, len(chunks))
        emit(method="turn/completed", params={"threadId":session,"turn":{"id":turn,"status":"completed"}})
    else:
        raise RuntimeError("Unexpected Markdown fixture request")
`;

let browser;
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(peer, provider, { mode: 0o600 });
  writeFileSync(join(root, "chunks.json"), JSON.stringify(chunks), { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"].map(name =>
        [name, { disabled: true, probe: false }])),
      codex: { command: "/usr/bin/python3", args: ["-B", peer, root], probe: false, timeoutSeconds: 180,
        models: [{ id: "markdown-fixture", label: "Fixture model", isDefault: true }], defaultModel: "markdown-fixture" },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  browser = await chromium.launch({ channel: "chrome", headless: true });

  for (const [label, width, height] of widths) {
    const context = await browser.newContext({ viewport: { width, height }, locale: "en-US", serviceWorkers: "block" });
    try {
      const workspaceName = "Markdown " + label;
      const directory = join(checkout, workspaceName);
      mkdirSync(directory);
      const { id: workspaceId } = cli("workspace", "create", directory);
      const { id: agentId } = cli("run", "--workspace", workspaceId, "--provider", "codex", "--no-wait", "seed");
      assert.equal(cli("wait", agentId).status, "idle");
      const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
      const pageErrors = [];
      const externalRequests = [];
      const origin = "http://" + endpoint.listen;
      page.on("pageerror", error => pageErrors.push(error.name));
      page.on("request", request => {
        const url = new URL(request.url());
        if (["http:", "https:"].includes(url.protocol) && url.origin !== origin) {
          externalRequests.push(url.origin);
        }
      });
      const route = `http://${endpoint.listen}/h/${endpoint.serverId}/workspace/${workspaceId}?open=${encodeURIComponent("agent:" + agentId)}`;
      const composer = page.getByRole("textbox", { name: "Message agent..." }).filter({ visible: true }).first();
      const assistant = page.getByTestId("assistant-message").filter({ visible: true });
      const fence = assistant.locator('[data-paseo-markdown-tag="pre"][data-paseo-markdown-language="rust"]');
      const code = fence.locator('[data-paseo-markdown-tag="code"]');
      const paragraph = assistant.getByText(outro, { exact: true });
      const opening = assistant.getByText(intro, { exact: true });
      const reply = assistant.last();
      const bold = reply.locator("strong");
      const link = reply.getByRole("link", { name: linkText, exact: true });
      const assertInlineFinished = async () => {
        await expect(bold).toHaveText(boldText);
        await expect(bold).toHaveCSS("font-weight", "700");
        await expect(link).toHaveCount(1);
        await expect(link.and(reply.locator("a"))).toHaveAttribute("href", linkUrl);
        await expect(reply.getByText(linkText + ". Done.", { exact: true })).toBeVisible();
        await expect(reply).not.toContainText(/\*\*|\[|https:/);
      };
      const advance = stage => writeFileSync(join(root, `${label}.${stage}`), "", { flag: "wx", mode: 0o600 });
      const assertCode = async expected => {
        await expect(fence).toHaveCount(1, { timeout: 20_000 });
        // Text assertions normally collapse whitespace; the exact code must survive highlighting.
        await expect.poll(() => code.allTextContents(), { timeout: 20_000 }).toEqual([expected]);
        await expect(opening).toHaveCount(1);
      };
      const assertLive = () => assert.equal(rpc("agent.get", { id: agentId }).status, "running");

      await page.goto("http://" + endpoint.listen);
      if (label === "narrow") await page.getByRole("button", { name: "Open menu", exact: true }).click();
      const workspace = page.locator('[data-testid^="sidebar-workspace-row-"]')
        .filter({ hasText: workspaceName, visible: true });
      await workspace.click({ timeout: 20_000 });
      await page.waitForURL(url => url.pathname.includes(workspaceId));
      await page.goto(route);
      await expect(composer).toBeVisible({ timeout: 20_000 });
      assert.ok(ticketCount() > 0, "Chromium did not authenticate as the owner");
      await expect(assistant.getByText("Markdown fixture ready.", { exact: true })).toBeVisible();
      await composer.fill(label);
      await composer.press("Enter");
      await expect(bold).toContainText("Bold");
      await expect(bold).toHaveCSS("font-weight", "700");
      await expect(reply).not.toContainText("*");
      await expect(reply).not.toContainText("fixture text");
      await expect(fence).toHaveCount(0);
      assertLive();

      // A cold history page for this same running turn must also stay live.
      await page.reload({ waitUntil: "domcontentloaded" });
      await expect(bold).toContainText("Bold", { timeout: 20_000 });
      await expect(reply).not.toContainText("*");
      assertLive();

      advance(1);
      await assertCode(lines.slice(0, 48).join("\n"));
      await expect(bold).toHaveText(boldText);
      await expect(paragraph).toHaveCount(0);
      assertLive();

      advance(2);
      await assertCode(source);
      await expect(paragraph).toHaveCount(0);
      assertLive();

      advance(3);
      await expect(paragraph).toBeVisible({ timeout: 20_000 });
      await expect(paragraph).toHaveCount(1);
      await assertCode(source);
      await expect(reply.getByText(linkText, { exact: true })).toBeVisible();
      await expect(link).toHaveCount(0);
      await expect(reply.locator("a")).toHaveCount(0);
      await expect(reply).not.toContainText(/\[|https:/);
      assertLive();

      advance(4);
      await assertInlineFinished();
      assertLive();

      advance(5);
      assert.equal(cli("wait", agentId).status, "idle");
      await assertCode(source);
      await expect(paragraph).toBeVisible();
      await expect(paragraph).toHaveCount(1);
      await assertInlineFinished();
      await page.reload();
      await assertCode(source);
      await expect(paragraph).toBeVisible();
      await expect(paragraph).toHaveCount(1);
      await assertInlineFinished();
      assert.deepEqual(pageErrors, []);
      assert.deepEqual(externalRequests, []);
      console.log(`PASS: ${label} Chromium rendered streamed bold, links, and exact fenced code across reload`);
    } finally {
      await context.close();
    }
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
