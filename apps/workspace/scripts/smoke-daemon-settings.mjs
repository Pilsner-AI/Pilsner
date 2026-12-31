// Verify saved daemon settings and live delivery between independent desktop owners.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const root = mkdtempSync(join(tmpdir(), "pilsner-daemon-settings-"));
const home = join(root, "host");
const endpointFile = join(home, "runtime/endpoint.json");
const configFile = join(home, "config.json");
const readJson = path => JSON.parse(readFileSync(path, "utf8"));
const snapshot = () => readJson(endpointFile);
const saved = () => readJson(configFile);
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 45000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8" },
}));
let browser;

try {
  const executable = "private-provider-command-" + randomUUID();
  const command = join(root, executable);
  const environment = "private-provider-environment-" + randomUUID();
  const argument = "private-provider-argument-" + randomUUID();
  const passwordFile = join(home, "private-password-file-" + randomUUID());
  const secret = "private-fixture-password-" + randomUUID();
  const sentinels = [executable, environment, argument, passwordFile, secret];
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(command, "#!/bin/sh\nprintf 'codex-cli 0.0.0\\n'\n", { mode: 0o700 });
  writeFileSync(passwordFile, secret + "\n", { mode: 0o600 });
  const initial = {
    listen: "127.0.0.1:0",
    idleRuntimeCleanup: true,
    passwordFile,
    providers: {
      ...Object.fromEntries(["claude", "copilot", "omp", "opencode", "pi"]
        .map(provider => [provider, { disabled: true, probe: false }])),
      codex: { disabled: true, probe: false, command, args: [argument], env: { FIXTURE_ENV: environment } },
    },
  };
  writeFileSync(configFile, JSON.stringify(initial), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const project = join(root, "sample-project");
  mkdirSync(project);
  cli("workspace", "create", project);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const hostRoute = "http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  let leaked = false;
  const settingsTypes = new Set(["get_daemon_config_response", "set_daemon_config_response"]);
  const watch = async () => {
    const context = await browser.newContext({
      viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
    });
    const owner = await desktopOwner(context, endpoint, snapshot, cli);
    const { page } = owner;
    const wire = { reads: 0, writes: 0, pushed: [] };
    page.on("websocket", ws => ws.on("framereceived", ({ payload }) => {
      if (typeof payload !== "string" || !payload.startsWith("{")) return;
      const message = JSON.parse(payload).message;
      const push = message?.type === "status" && message.payload?.status === "daemon_config_changed";
      if (!settingsTypes.has(message?.type) && !push) return;
      leaked ||= sentinels.some(value => payload.includes(value));
      if (push) wire.pushed.push(message.payload.config?.idleRuntimeCleanup);
      if (message.type === "get_daemon_config_response") wire.reads++;
      if (message.type === "set_daemon_config_response") wire.writes++;
    }));
    page.setDefaultTimeout(15000);
    await page.goto(hostRoute + "/daemon");
    const toggle = page.getByTestId("host-page-idle-runtime-cleanup-switch").filter({ visible: true }).first();
    await expect(toggle).toHaveAttribute("aria-checked", "true", { timeout: 20000 });
    await expect.poll(() => wire.reads).toBeGreaterThan(0);
    assert.ok(owner.ticketCount() > 0);
    return { page, toggle, wire };
  };
  const editor = await watch();
  const observer = await watch();

  async function changeIdle(enabled) {
    const pushes = observer.wire.pushed.length;
    await editor.toggle.click();
    for (const { toggle } of [editor, observer]) {
      await expect(toggle).toHaveAttribute("aria-checked", String(enabled));
    }
    await expect.poll(() => observer.wire.pushed.slice(pushes)).toContain(enabled);
    await expect.poll(() => saved().idleRuntimeCleanup).toBe(enabled);
    assert.deepEqual(saved(), { ...initial, idleRuntimeCleanup: enabled });
  }
  await changeIdle(false);
  const beforeReload = editor.wire.reads;
  await editor.page.reload();
  await expect(editor.toggle).toHaveAttribute("aria-checked", "false");
  await expect.poll(() => editor.wire.reads).toBeGreaterThan(beforeReload);
  await changeIdle(true);
  assert.equal(editor.wire.writes, 2);
  assert.equal(observer.wire.writes, 0);

  // Directly open the provider detail: its Enabled switch remains present when disabled.
  await editor.page.goto(hostRoute + "/providers/codex");
  const provider = editor.page.getByTestId("provider-detail")
    .getByRole("switch", { name: "Enabled", exact: true }).filter({ visible: true }).first();
  await expect(provider).toHaveAttribute("aria-checked", "false");
  for (const enabled of [true, false]) {
    await provider.click();
    await expect(provider).toHaveAttribute("aria-checked", String(enabled));
    await expect.poll(() => saved().providers.codex.disabled).toBe(!enabled);
    assert.deepEqual(saved(), {
      ...initial, providers: {
        ...initial.providers, codex: { ...initial.providers.codex, disabled: !enabled },
      },
    });
  }
  assert.equal(editor.wire.writes, 4);
  await editor.page.goto(hostRoute + "/daemon");
  const delivery = (owner, label) => owner.page.getByRole("button", {
    name: "Delivery method: " + label, exact: true,
  }).filter({ visible: true }).first();
  let currentMethod = "Off";
  for (const [label, transport] of [
    ["Local adapter with receipts", "socketReceipts"],
    ["Local adapter", "socket"],
    ["Off", "socket"],
  ]) {
    await delivery(editor, currentMethod).click();
    await editor.page.getByText(label, { exact: true }).filter({ visible: true }).last().click();
    for (const owner of [editor, observer]) await expect(delivery(owner, label)).toBeVisible();
    assert.equal(saved().mobilePushTransport, transport);
    assert.equal(saved().mobilePushDelivery, label !== "Off");
    currentMethod = label;
  }
  assert.equal(editor.wire.writes, 7);
  assert.equal(observer.wire.writes, 0);
  console.log("PASS: provider receipts, legacy handoff and off persist and synchronize across owners");
  assert.equal(readFileSync(passwordFile, "utf8"), secret + "\n");
  assert.equal(leaked, false, "Daemon settings responses exposed private launch or authentication config");
  console.log("PASS: daemon settings persistence, mounted second-owner updates, provider enabling, and private config isolation");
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
