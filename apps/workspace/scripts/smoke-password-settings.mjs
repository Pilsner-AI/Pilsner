// Verify both the owner-only Devices sheet and server-driven updates on another owner socket.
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
const root = mkdtempSync(join(tmpdir(), "pilsner-password-settings-"));
const home = join(root, "host");
const endpointFile = join(home, "runtime/endpoint.json");
const config = join(home, "config.json");
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, timeout: 45000, encoding: "utf8",
  env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "C.UTF-8" },
}));
let browser;

try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(config, JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const project = join(root, "sample-project");
  mkdirSync(project);
  cli("workspace", "create", project);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const route = "http://" + endpoint.listen + "/settings/hosts/" + endpoint.serverId + "/devices";
  browser = await chromium.launch({ channel: "chrome", headless: true });
  let mutations = 0;
  const devices = async () => {
    const context = await browser.newContext({
      viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
    });
    const owner = await desktopOwner(context, endpoint, snapshot, cli);
    const { page } = owner;
    page.on("websocket", ws => ws.on("framesent", ({ payload }) => {
      if (typeof payload === "string" && payload.startsWith("{") &&
          JSON.parse(payload).message?.type === "daemon.auth.password.set.request") mutations++;
    }));
    page.setDefaultTimeout(15000);
    await page.goto(route);
    const row = page.getByTestId("devices-password-row").filter({ visible: true }).first();
    await expect(row).toContainText("Password access is off", { timeout: 20000 });
    assert.ok(owner.ticketCount() > 0);
    return { page, row };
  };
  const { page, row } = await devices();
  const observer = await devices();
  const field = name => page.getByTestId("daemon-password-" + name);
  const save = async value => {
    await field("new-input").fill(value);
    await field("confirm-input").fill(value);
    await field("submit-button").click();
  };
  await row.click();
  await expect(field("new-input-field-hint")).toContainText("12 to 256 UTF-8 bytes");
  await save("a".repeat(11));
  await expect(field("new-input-field-error")).toContainText("at least 12");
  assert.equal(mutations, 0);
  await save(randomUUID());
  for (const device of [row, observer.row]) {
    await expect(device).toContainText("Required for remote connections", { timeout: 15000 });
  }
  const verifier = () => JSON.parse(readFileSync(config, "utf8")).passwordVerifier;
  const old = verifier();
  assert.ok(old);
  await row.click();
  await expect(field("form-change")).toBeVisible();
  await expect(field("current-input")).toHaveCount(0);
  await save(randomUUID() + randomUUID() + randomUUID());
  await expect(field("form-change")).toBeHidden({ timeout: 15000 });
  assert.ok(verifier() && verifier() !== old);
  await page.reload();
  await expect(row).toContainText("Required for remote connections", { timeout: 15000 });
  await row.click();
  const confirmation = page.waitForEvent("dialog");
  const remove = field("remove-trigger").click();
  const dialog = await confirmation;
  assert.match(dialog.message(), /turns off password access/);
  await dialog.accept();
  await remove;
  for (const device of [row, observer.row]) {
    await expect(device).toContainText("Password access is off", { timeout: 15000 });
  }
  assert.ok(verifier() === undefined);
  assert.equal(mutations, 3);
  console.log("PASS: owner Devices sheet, negotiated limits, change, reload, removal and live second-window status");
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
