// Run Chromium and a disposable vendor Claude Code CLI against a loopback model.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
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
const interrupt = process.argv[4] === "--rewind-interrupt-only";
const rewindOnly = process.argv[4] === "--rewind-only" || interrupt;
const subagentsOnly = process.argv[4] === "--subagents-only";
const nestedOnly = process.argv[4] === "--nested-only";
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
const planRows = [];
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(config, { mode: 0o700 });
  if (nestedOnly) {
    writeFileSync(join(config, "settings.json"), JSON.stringify({
      permissions: { allow: ["Bash(sleep 1)", "Bash(sleep 4)", "Bash(printf *)"] },
    }), { mode: 0o600 });
  }
  mkdirSync(join(project, "docs"), { recursive: true });
  writeFileSync(join(project, "README.md"), readme);
  writeFileSync(join(project, "docs/product.md"), "Community gardeners track shared plots.\n");
  writeFileSync(join(project, "docs/architecture.md"), "A local index reads a directory of plot records.\n");
  writeFileSync(join(project, "package.json"), '{"name":"orchard-fixture","private":true}\n');
  copyFileSync(join(fixtures, "claude_loopback_inspect.js"), join(project, "inspect-project.js"));
  if (subagentsOnly) {
    copyFileSync(join(fixtures, "claude_loopback_workflow_row.js"), join(project, "workflow-row.js"));
    writeFileSync(join(root, "observer-password"), "fixture-observer-only\n", { mode: 0o600 });
  }
  model = spawn("/usr/bin/python3", ["-B", join(fixtures, "claude_loopback_model.py"), root],
    { env, stdio: ["ignore", "pipe", "inherit"] });
  const lines = createInterface({ input: model.stdout });
  const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
  assert.match(port, /^[1-9][0-9]{0,4}$/);
  const fixtureCommand = interrupt ? join(root, "claude-lost-reply") : claude;
  if (interrupt) {
    copyFileSync(join(fixtures, "claude_rewind_lost_reply.py"), fixtureCommand);
    chmodSync(fixtureCommand, 0o700);
  }
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0", relayEnabled: false,
    ...(subagentsOnly ? { passwordFile: join(root, "observer-password") } : {}),
    providers: {
      ...Object.fromEntries(["codex", "copilot", "omp", "opencode", "pi"].map(
        name => [name, { disabled: true, probe: false }])),
      claude: {
        command: fixtureCommand, probe: false,
        models: [{ id: "haiku", label: "Claude Haiku", isDefault: true }],
        defaultModel: "haiku",
        env: {
          CLAUDE_CONFIG_DIR: config, ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`,
          ANTHROPIC_API_KEY: "fixture-only", DISABLE_TELEMETRY: "1",
          DISABLE_NON_ESSENTIAL_MODEL_CALLS: "1", CLAUDE_CODE_WORKFLOWS: "1",
          ...(interrupt ? { PILSNER_FIXTURE_CLAUDE: claude } : {}),
        },
      },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  const { id: workspaceId } = cli("workspace", "create", project, "--name", "Orchard");
  browser = await chromium.launch({ channel: "chrome", headless: true });
  let context = await browser.newContext({ viewport: { width: 1440, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  let { page } = await desktopOwner(context, endpoint, snapshot, cli);
  page.on("websocket", socket => socket.on("framereceived", ({ payload }) => {
    if (typeof payload !== "string") return;
    const frame = JSON.parse(payload).message;
    if (frame?.type === "fetch_agent_timeline_response" || frame?.type === "agent_stream") {
      const items = frame.payload.entries?.map(entry => entry.item) ?? [frame.payload.event?.item];
      const plans = items.filter(item => item?.detail?.type === "plan");
      if (plans.length) planRows.push([frame.type, plans.map(item => item.metadata?.approved)]);
    }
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
  await page.getByTestId(`sidebar-workspace-row-${endpoint.serverId}:${workspaceId}`)
    .filter({ visible: true }).click({ timeout: 30_000 });

  if (rewindOnly) {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      modeId: "acceptEdits", title: "Native rewind" });
    const qa = join(project, "qa.txt");
    const nativeBytes = "CLAUDE_NATIVE_CHECKPOINT\n";
    const user = marker => page.getByTestId("user-message").filter({ hasText: marker });
    const boundaryIds = new Map();
    page.on("websocket", socket => socket.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string") return;
      const item = JSON.parse(payload).message?.payload?.event?.item;
      if (item?.type === "user_message" && item.messageId) boundaryIds.set(item.text, item.messageId);
    }));
    await open(id);
    const keep = "CLAUDE_FIXTURE_REWIND_KEEP";
    const first = "CLAUDE_FIXTURE_REWIND_FIRST";
    const write = "CLAUDE_FIXTURE_REWIND_WRITE";
    const follow = "CLAUDE_FIXTURE_REWIND_FOLLOW";
    const resumed = "CLAUDE_FIXTURE_REWIND_RESUMED";
    const submit = async (marker, turns) => {
      const composer = page.getByRole("textbox", { name: "Message agent..." }).first();
      await expect(composer).toBeEditable();
      await composer.fill(marker);
      await composer.press("Enter");
      await expect(message(page, marker)).toBeVisible({ timeout: 35_000 });
      await expect.poll(() => info(id).status).toBe("idle");
      assert.deepEqual(requests().findLast(row => row.text === marker)?.turns, turns);
    };
    const rewind = async (marker, mode) => {
      await user(marker).locator('[data-message-text="true"]').hover();
      await user(marker).getByTestId("rewind-menu-trigger").click();
      await expect(page.getByTestId("rewind-menu-files")).toHaveCount(0);
      await page.getByTestId(`rewind-menu-${mode}`).click();
      await expect(user(marker)).toHaveCount(0, { timeout: 30_000 });
    };
    await submit(first, [first]);
    const original = info(id).sessionId;
    await rewind(first, "conversation");
    assert.ok(!info(id).sessionId);
    await submit(keep, [keep]);
    const source = info(id).sessionId;
    assert.notEqual(source, original);
    await submit(write, [keep, write]);
    assert.equal(readFileSync(qa, "utf8"), nativeBytes);
    await expect.poll(() => boundaryIds.get(write)).toMatch(/^prompt:\d+$/);
    const target = boundaryIds.get(write);
    if (interrupt) {
      assert.throws(() => rpc("agent.rewind", { id, messageId: target, mode: "both" }), /unresolved/i);
      assert.equal(existsSync(qa), false);
      assert.equal(info(id).sessionId, source);
      cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
      const status = rpc("agent.rewind.status", { id });
      assert.equal(status.needsReview, true);
      assert.throws(() => rpc("agent.rewind", { id, messageId: target, mode: "both" }), /unresolved rewind/i);
      assert.throws(() => rpc("agent.rewind.keep-original", { id, requestId: status.requestId }), /No such file/i);
      await page.reload();
      await expect(message(page, write)).toBeVisible({ timeout: 35_000 });
      console.log("PASS: lost native restore reply leaves the original session and an unresolved receipt across restart");
    } else {
      assert.throws(() => rpc("agent.rewind", { id, messageId: "prompt:0", mode: "both" }), /invalid/i);
      writeFileSync(qa, "manual edit\n");
      assert.throws(() => rpc("agent.rewind", { id, messageId: target, mode: "both" }), /changed after/i);
      assert.equal(readFileSync(qa, "utf8"), "manual edit\n");
      assert.equal(info(id).sessionId, source);
      const outside = join(root, "outside-checkout.txt");
      writeFileSync(outside, nativeBytes);
      rmSync(qa);
      symlinkSync(outside, qa);
      assert.throws(() => rpc("agent.rewind", { id, messageId: target, mode: "both" }), /outside its supported bounds/i);
      assert.equal(readFileSync(outside, "utf8"), nativeBytes);
      rmSync(qa);
      writeFileSync(qa, nativeBytes);
      await rewind(write, "both");
      await expect(message(page, write)).toHaveCount(0);
      await expect(message(page, keep)).toBeVisible();
      const branch = info(id).sessionId;
      assert.ok(branch && branch !== source);
      assert.equal(existsSync(qa), false);
      assert.throws(() => rpc("agent.rewind", { id, messageId: target, mode: "both" }), /active turn/i);
      await submit(follow, [keep, follow]);
      assert.equal(info(id).sessionId, branch);
      cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
      await page.reload();
      await expect(message(page, follow)).toBeVisible({ timeout: 35_000 });
      await expect(message(page, write)).toHaveCount(0);
      await submit(resumed, [keep, follow, resumed]);
      assert.equal(info(id).sessionId, branch);
      console.log("PASS: native Claude empty rewind and combined rewind, manual-edit and stale-target refusal, and branch continuation after daemon restart");
    }
  }

  if (subagentsOnly) {
    const create = title => rpc("agent.create", { workspaceId, provider: "claude", model: "haiku", title }).id;
    const workflowId = create("Native workflow lifecycle");
    const agentId = create("Native Agent child");
    const track = () => page.getByTestId("subagents-track-header").filter({ visible: true });
    const reopen = async id => {
      await context.close();
      context = await browser.newContext({ viewport: { width: 1440, height: 900 },
        locale: "en-US", serviceWorkers: "block" });
      ({ page } = await desktopOwner(context, endpoint, snapshot, cli));
      await page.goto(base);
      await page.getByTestId(`sidebar-workspace-row-${endpoint.serverId}:${workspaceId}`)
        .filter({ visible: true }).click({ timeout: 30_000 });
      await open(id);
    };
    const openTrack = async () => {
      await expect(track()).toBeVisible({ timeout: 30_000 });
      if (await track().getAttribute("aria-expanded") !== "true") await track().click();
    };
    const completedRow = async (title, marker, prompt = null) => {
      await openTrack();
      const row = page.getByTestId(/^subagents-track-row-/).filter({
        has: page.getByText(title, { exact: true }),
      });
      await expect(row).toHaveCount(1);
      await expect(row.getByRole("progressbar")).toHaveCount(0, { timeout: 35_000 });
      await row.click();
      const panel = page.getByTestId("provider-subagent-panel").filter({
        has: page.getByTestId("assistant-message").filter({ hasText: marker }),
        visible: true,
      });
      await expect(panel).toBeVisible();
      await expect(panel.getByTestId("assistant-message").filter({ hasText: marker })).toBeVisible();
      await expect(panel.getByRole("textbox")).toHaveCount(0);
      if (prompt) {
        await expect(panel.getByTestId("user-message").filter({ hasText: prompt })).toBeVisible();
      } else {
        await expect(panel.getByTestId("provider-subagent-pane-subtitle")).toHaveText("Workflow");
      }
    };
    const verifyObserver = (id, other, marker) => {
      execFileSync("/usr/bin/python3", ["-B", join(fixtures, "claude_child_scope_probe.py"),
        endpoint.listen, join(root, "observer-password"), id, other, marker], { env, timeout: 15_000 });
    };
    const workflowTitle = "Verify the Orchard workflow lifecycle";
    const workflowMarker = "ORCHARD_WORKFLOW_ROW_OK";
    const childTitle = "orchard_sentinel";
    const childMarker = "ORCHARD_NATIVE_CHILD_SENTINEL";
    await open(workflowId);
    rpc("agent.send", { id: workflowId, prompt: "CLAUDE_FIXTURE_WORKFLOW_ROW" });
    await page.getByRole("button", { name: "Allow once", exact: true }).click({ timeout: 25_000 });
    await openTrack();
    const running = page.getByTestId(/^subagents-track-row-/).filter({
      has: page.getByText(workflowTitle, { exact: true }),
    });
    await expect(running.getByRole("progressbar")).toBeVisible({ timeout: 20_000 });
    writeFileSync(join(root, "release-workflow"), "release\n");
    await expect(message(page, "ORCHARD_WORKFLOW_DONE")).toBeVisible({ timeout: 35_000 });
    await expect(message(page, workflowMarker)).toHaveCount(0);
    await page.getByTestId("subagents-track-header-panel-backdrop").click({ position: { x: 10, y: 10 } });
    const summaries = page.getByTestId("turn-summary");
    for (const summary of await summaries.all()) {
      if (await summary.getAttribute("aria-expanded") !== "true") await summary.click();
    }
    const parentTool = page.getByTestId("tool-call-badge").filter({
      has: page.getByText("Workflow", { exact: true }),
    });
    await expect(parentTool).toHaveCount(1);
    await expect(page.getByTestId("tool-call-badge").filter({ hasText: "Task Notification" })).toHaveCount(0);
    await completedRow(workflowTitle, workflowMarker);

    await reopen(agentId);
    rpc("agent.send", { id: agentId, prompt: "CLAUDE_FIXTURE_AGENT_PARENT" });
    await expect(message(page, "ORCHARD_AGENT_DONE")).toBeVisible({ timeout: 35_000 });
    await expect(message(page, childMarker)).toHaveCount(0);
    await completedRow(childTitle, childMarker, "CLAUDE_FIXTURE_AGENT_CHILD");
    await page.getByTestId("parent-agent-callout-open").filter({ visible: true }).click();
    await expect(message(page, "ORCHARD_AGENT_DONE")).toBeVisible();
    cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
    verifyObserver(workflowId, agentId, workflowMarker);
    verifyObserver(agentId, workflowId, childMarker);
    await reopen(workflowId);
    await completedRow(workflowTitle, workflowMarker);
    await reopen(agentId);
    await completedRow(childTitle, childMarker, "CLAUDE_FIXTURE_AGENT_CHILD");
    console.log("PASS: native workflow lifecycle and structured report, native Agent child history, scope checks and restart");
  }

  if (nestedOnly) {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      modeId: "default", title: "Native nested Claude ownership" });
    const compose = async (pane, title) => {
      await pane.getByTestId("subagents-track-header").filter({ visible: true }).click({ timeout: 30_000 });
      const menu = page.getByTestId("subagents-track-header-panel").filter({ visible: true });
      const rows = menu.getByTestId(/^subagents-track-row-(?!meta-|facts-)/);
      await expect(rows).toHaveCount(1);
      await expect(rows).toContainText(title);
      await rows.filter({ has: page.getByText(title, { exact: true }) }).click();
    };
    const panel = reply => page.getByTestId("provider-subagent-panel").filter({
      has: page.getByTestId("assistant-message").filter({ hasText: reply }),
      visible: true,
    });
    const verify = async () => {
      await expect(message(page, "ORCHARD_ROOT_DONE")).toBeVisible({ timeout: 50_000 });
      await expect(message(page, "ORCHARD_NESTED_DONE")).toHaveCount(0);
      await expect(page.getByText("Task notification", { exact: true })).toHaveCount(0);
      await compose(page, "direct_owner");
      const direct = panel("ORCHARD_DIRECT_DONE");
      await expect(direct).toBeVisible();
      await expect(direct).not.toContainText("ORCHARD_NESTED_DONE");
      await expect(direct.getByText("Task notification", { exact: true })).toHaveCount(0);
      await compose(direct, "nested_owner");
      const nested = panel("ORCHARD_NESTED_DONE");
      await expect(nested).toBeVisible();
      const summary = nested.getByTestId("turn-summary");
      for (const item of await summary.all()) {
        if (await item.getAttribute("aria-expanded") !== "true") await item.click();
      }
      await expect(nested.getByTestId("tool-call-badge").filter({ hasText: /Background command|Orchard background fixture/i }))
        .toHaveCount(1).catch(async error => { console.error(await nested.ariaSnapshot()); throw error; });
    };
    await open(id);
    rpc("agent.send", { id, prompt: "CLAUDE_FIXTURE_TREE_ROOT" });
    await expect.poll(() => requests().length, { timeout: 12_000 }).toBeGreaterThan(0)
      .catch(error => { console.error("Nested launch activity:", rpc("agent.logs", { id })); throw error; });
    await verify();
    cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
    await context.close();
    context = await browser.newContext({ viewport: { width: 1440, height: 900 },
      locale: "en-US", serviceWorkers: "block" });
    ({ page } = await desktopOwner(context, endpoint, snapshot, cli));
    await page.goto(base);
    await page.getByTestId(`sidebar-workspace-row-${endpoint.serverId}:${workspaceId}`)
      .filter({ visible: true }).click({ timeout: 30_000 });
    await open(id);
    await verify();
    console.log("PASS: Claude grandchild owns its reply and background notification before and after restart");
  }

  if (process.argv[4] !== "--inspect-only" && !rewindOnly && !subagentsOnly && !nestedOnly) {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      modeId: "plan", title: "Native plan review" });
    await open(id);
    const recorded = label => page.getByTestId("timeline-plan-card")
      .filter({ has: page.getByRole("button", { name: label, exact: true }) });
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
    const verifyPlans = async () => {
      await expect(message(page, "PLAN_IMPLEMENTED")).toBeVisible({ timeout: 30_000 });
      const summaries = page.getByTestId("turn-summary");
      for (const summary of await summaries.all()) {
        if (await summary.getAttribute("aria-expanded") !== "true") await summary.click();
      }
      await expect(page.getByTestId("timeline-plan-card")).toHaveCount(2, { timeout: 30_000 });
      const rejected = recorded("Rejected plan");
      const button = rejected.getByRole("button", { name: "Rejected plan", exact: true });
      await expect(button).toHaveAttribute("aria-expanded", "false");
      await expect(recorded("Approved plan")).toContainText("README.md");
      await button.click();
      await expect(rejected).toContainText("README.md");
      await button.click();
    };
    await page.reload();
    await verifyPlans();
    cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
    await page.reload();
    await verifyPlans();
    console.log("PASS: Chromium rejected and approved native plans, edited README only after approval, and reopened both resolved plans after daemon restart");
  }

  if (process.argv[4] !== "--plan-only" && !rewindOnly && !subagentsOnly && !nestedOnly) {
    const { id } = rpc("agent.create", { workspaceId, provider: "claude", model: "haiku",
      title: "Native project inspection" });
    await open(id);
    rpc("agent.send", { id, prompt: "CLAUDE_FIXTURE_INSPECT: Inspect the Orchard fixture using its Workflow script." });
    await page.getByRole("button", { name: "Allow once", exact: true }).click({ timeout: 20_000 });
    await expect(message(page, "PROJECT_INSPECTION_DONE")).toBeVisible({ timeout: 45_000 });
    const child = requests().find(row => row.case === "CLAUDE_FIXTURE_INSPECT_CHILD" && row.text);
    assert.deepEqual(child?.results, Array.from({ length: 4 }, () => ["Read", false]));
    assert.equal(requests().filter(row => row.case === "CLAUDE_FIXTURE_INSPECT" && row.tool === "Workflow").length, 1);
    await expect(message(page, "What Orchard is")).toHaveCount(0);
    const verifyReport = async () => {
      const track = page.getByTestId("subagents-track-header");
      await expect(track).toBeVisible({ timeout: 30_000 });
      if (await track.getAttribute("aria-expanded") !== "true") await track.click();
      const row = page.getByTestId(/^subagents-track-row-/).filter({
        has: page.getByText("Inspect the Orchard fixture project", { exact: true }),
      });
      await expect(row).toBeVisible();
      await expect(row.getByRole("progressbar")).toHaveCount(0);
      await row.click();
      const panel = page.getByTestId("provider-subagent-panel");
      await expect(panel).toBeVisible();
      for (const heading of ["What Orchard is", "Who it is for", "How it works", "Repository structure"]) {
        await expect(panel.getByText(heading, { exact: false })).toBeVisible();
      }
      await expect(panel.getByText("export const meta", { exact: false })).toHaveCount(0);
      await expect(panel.getByText("CLAUDE_FIXTURE_INSPECT_CHILD", { exact: false })).toHaveCount(0);
    };
    await verifyReport();
    cli("daemon", "restart", "--listen", endpoint.listen, "--web", web, "--timeout", "30");
    await open(id);
    await verifyReport();
    console.log("PASS: native Claude Workflow read four fixture files and showed its report in the generic child pane");
  }
} catch (error) {
  console.error("Loopback requests:", JSON.stringify(requests()), "Plan frames:", planFrames, "Resolved:", planRows);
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
