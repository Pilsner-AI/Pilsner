// Run Chromium and a disposable vendor Claude Code CLI against a loopback model.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.equal(process.env.PILSNER_OFFLINE, "1", "Run inside the offline launcher");
assert.ok(process.argv[2] && process.argv[3], "Pass the built Pilsner and a disposable Claude Code binary");
const binary = resolve(process.argv[2]);
const claude = resolve(process.argv[3]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
assert.ok(existsSync(join(web, "index.html")), "Build the workspace web app first");
const require = createRequire(process.env.PILSNER_WORKSPACE_DEPS
  ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json") : import.meta.url);
const { chromium, expect } = require("@playwright/test");
const fixtures = fileURLToPath(new URL("../../../tests/", import.meta.url));
const root = mkdtempSync(join(tmpdir(), "pilsner-real-claude-"));
const home = join(root, "host");
const config = join(root, "config");
const project = join(root, "project");
const journal = join(root, "requests.jsonl");
const endpointFile = join(home, "runtime/endpoint.json");
const readme = "# Orchard fixture\n\nOrchard inventories community gardens.\n";
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  SHELL: "/bin/bash", TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { cwd: project, env, encoding: "utf8", timeout: 65_000 }));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const info = id => rpc("agent.get", { id });
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const requests = () => existsSync(journal) ? readFileSync(journal, "utf8").trim()
  .split("\n").filter(Boolean).map(JSON.parse) : [];
const message = (page, text) => page.getByTestId("assistant-message").filter({ hasText: text });
let model;
let browser;
const planFrames = [];
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(config, { mode: 0o700 });
  mkdirSync(join(project, "docs"), { recursive: true });
  writeFileSync(join(project, "README.md"), readme);
  writeFileSync(join(project, "docs/product.md"), "Community gardeners track shared plots.\n");
  writeFileSync(join(project, "docs/architecture.md"), "A local index reads a directory of plot records.\n");
  writeFileSync(join(project, "package.json"), '{"name":"orchard-fixture","private":true}\n');
  copyFileSync(join(fixtures, "claude_loopback_inspect.js"), join(project, "inspect-project.js"));
  model = spawn("/usr/bin/python3", ["-B", join(fixtures, "claude_loopback_model.py"), root],
    { env, stdio: ["ignore", "pipe", "inherit"] });
  const lines = createInterface({ input: model.stdout });
  const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
  assert.match(port, /^[1-9][0-9]{0,4}$/);
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0", relayEnabled: false,
    providers: {
      ...Object.fromEntries(["codex", "copilot", "omp", "opencode", "pi"].map(
        name => [name, { disabled: true, probe: false }])),
      claude: {
        command: claude, probe: false,
        models: [{ id: "haiku", label: "Claude Haiku", isDefault: true }],
        defaultModel: "haiku",
        env: {
          CLAUDE_CONFIG_DIR: config, ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`,
          ANTHROPIC_API_KEY: "fixture-only", DISABLE_TELEMETRY: "1",
          DISABLE_NON_ESSENTIAL_MODEL_CALLS: "1", CLAUDE_CODE_WORKFLOWS: "1",
        },
      },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  const { id: workspaceId } = cli("workspace", "create", project, "--name", "Orchard");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  const { page } = await desktopOwner(context, endpoint, snapshot, cli);
  page.on("websocket", socket => socket.on("framereceived", ({ payload }) => {
    if (typeof payload !== "string" || !payload.includes("pendingPermissions") &&
        !payload.includes("agent_permission_request")) return;
    const frame = JSON.parse(payload).message;
    const permissions = frame?.payload?.request ? [frame.payload.request] :
      [frame?.payload?.agent, frame?.payload?.delta?.agent]
        .flatMap(agent => agent?.pendingPermissions ?? []);
    for (const permission of permissions.filter(permission => permission.kind === "plan")) {
      planFrames.push([frame.type, typeof permission.metadata?.planText === "string"]);
    }
  }));
  const base = `http://${endpoint.listen}`;
  const open = id => page.goto(`${base}/h/${endpoint.serverId}/workspace/${workspaceId}?open=agent:${id}`);
  await page.goto(base);
  await page.locator('[data-testid^="sidebar-workspace-row-"]').filter({
    hasText: "Orchard", visible: true,
  }).click({ timeout: 30_000 });

  if (process.argv[4] !== "--inspect-only") {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      modeId: "plan", title: "Native plan review" });
    await open(id);
    for (const [marker, decision, answer] of [
      ["REJECT", "deny", "PLAN_REJECTED"],
      ["APPROVE", "accept", "PLAN_IMPLEMENTED"],
    ]) {
      rpc("agent.send", { id, prompt: `CLAUDE_FIXTURE_${marker}: Plan to append Hello to README.md.` });
      const plan = page.getByTestId("permission-plan-card");
      await expect(plan).toContainText("README.md", { timeout: 35_000 });
      await page.reload();
      await expect(plan).toContainText("README.md", { timeout: 35_000 });
      assert.equal(readFileSync(join(project, "README.md"), "utf8"), readme);
      await plan.getByTestId(`permission-request-${decision}`).click();
      if (decision === "accept") {
        const allow = page.getByRole("button", { name: "Allow once", exact: true });
        await expect(allow).toBeVisible({ timeout: 20_000 });
        assert.equal(readFileSync(join(project, "README.md"), "utf8"), readme);
        await allow.click();
      }
      await expect(message(page, answer)).toBeVisible({ timeout: 35_000 });
      await expect.poll(() => info(id).status).toBe("idle");
      assert.equal(readFileSync(join(project, "README.md"), "utf8"),
        decision === "accept" ? readme + "Hello\n" : readme);
    }
    assert.deepEqual(requests().find(row => row.text === "PLAN_REJECTED").results.at(-1), ["ExitPlanMode", true]);
    assert.deepEqual(requests().find(row => row.text === "PLAN_IMPLEMENTED").results.at(-1), ["Write", false]);
    console.log("PASS: Chromium reloaded pending native plans, rejected one, and edited README only after approval");
  }

  if (process.argv[4] !== "--plan-only") {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      title: "Native project inspection" });
    await open(id);
    rpc("agent.send", { id, prompt: "CLAUDE_FIXTURE_INSPECT: Inspect the Orchard fixture using its Workflow script." });
    await page.getByRole("button", { name: "Allow once", exact: true }).click({ timeout: 20_000 });
    await expect(message(page, "PROJECT_INSPECTION_DONE")).toBeVisible({ timeout: 45_000 });
    const child = requests().find(row => row.case === "CLAUDE_FIXTURE_INSPECT_CHILD" && row.text);
    assert.deepEqual(child?.results, Array.from({ length: 4 }, () => ["Read", false]));
    assert.equal(requests().filter(row => row.case === "CLAUDE_FIXTURE_INSPECT" && row.tool === "Workflow").length, 1);
    console.log("PASS: native Claude Workflow read four fixture files and returned its report");
  }
} catch (error) {
  console.error("Loopback requests:", JSON.stringify(requests()), "Plan frames:", planFrames);
  throw error;
} finally {
  try {
    await browser?.close();
    if (existsSync(endpointFile)) cli("daemon", "stop", "--timeout", "30");
  } finally {
    if (model && model.exitCode === null && model.signalCode === null) {
      const exited = once(model, "exit");
      model.kill();
      await exited;
    }
    rmSync(root, { recursive: true, force: true });
  }
}
