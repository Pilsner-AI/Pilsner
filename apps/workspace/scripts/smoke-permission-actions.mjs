// Use a decision-only ACP peer to check the actual browser approval controls.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

assert.ok(process.argv[2], "Pass the integrated pilsner binary");
const binary = resolve(process.argv[2]);
const web = fileURLToPath(new URL("../packages/app/dist", import.meta.url));
const peer = fileURLToPath(new URL("../../../tests/sdk_acp_policy_journey.py", import.meta.url));
assert.ok(existsSync(peer) && existsSync(join(web, "index.html")));
const root = mkdtempSync(join(tmpdir(), "pilsner-permission-ui-"));
const home = join(root, "home");
const checkout = join(root, "checkout");
const record = join(root, "decisions.jsonl");
const endpointFile = join(home, "runtime/endpoint.json");
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: checkout, env, encoding: "utf8", timeout: 45_000,
}));
const rpc = (method, args) => cli("rpc", method, JSON.stringify(args));
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const outcomes = () => readFileSync(record, "utf8").trim().split("\n").filter(Boolean)
  .map(line => JSON.parse(line).outcome);

let browser;
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(checkout, { mode: 0o700 });
  writeFileSync(record, "", { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"].map(
        name => [name, { disabled: true, probe: false }])),
      "fixture-acp": { adapter: "acp", command: "/usr/bin/python3", probe: false,
        args: ["-I", "-B", peer, "--provider", record],
        models: [{ id: "fixture-model", label: "Fixture", isDefault: true }], defaultModel: "fixture-model" },
    },
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const endpoint = snapshot();
  const { id: workspaceId } = cli("workspace", "create", checkout, "--name", "Approval fixture");
  const { id } = rpc("agent.create", { workspaceId, provider: "fixture-acp", title: "Approval decisions" });
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 1380, height: 900 },
    locale: "en-US", serviceWorkers: "block" });
  const { page } = await desktopOwner(context, endpoint, snapshot, cli);
  const base = "http://" + endpoint.listen;
  const route = base + "/h/" + endpoint.serverId + "/workspace/" + workspaceId +
    "?open=" + encodeURIComponent("agent:" + id);
  const errors = [];
  page.on("pageerror", error => errors.push(error.name));
  await page.goto(base);
  await page.locator('[data-testid^="sidebar-workspace-row-"]').filter({
    hasText: "Approval fixture", visible: true,
  }).click({ timeout: 20_000 });
  await page.goto(route);
  const expected = [];
  for (const [action, result, width] of [
    ["Deny", { outcome: "selected", optionId: "never" }, 1380],
    ["Allow once", { outcome: "selected", optionId: "yes-once" }, 390],
    ["Cancel", { outcome: "cancelled" }, 390],
  ]) {
    await page.setViewportSize({ width, height: 900 });
    rpc("agent.send", { id, prompt: "ask native" });
    const button = page.getByRole("button", { name: action, exact: true });
    await expect(button).toBeVisible({ timeout: 15_000 });
    assert.deepEqual(outcomes(), expected);
    await button.click();
    expected.push(result);
    await expect.poll(outcomes, { timeout: 8000 }).toEqual(expected);
    await expect(button).toHaveCount(0);
    await expect.poll(() => rpc("agent.get", { id }).status).toBe("idle");
  }
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium sent ACP deny, allow once and cancellation at desktop and phone widths.");
} finally {
  try {
    await browser?.close();
  } finally {
    if (existsSync(endpointFile)) cli("daemon", "stop");
    rmSync(root, { recursive: true, force: true });
  }
}
