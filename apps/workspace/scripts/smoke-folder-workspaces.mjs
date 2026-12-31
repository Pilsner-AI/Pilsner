// Exercise the real picker, typed contract and local host in Chromium.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const { chromium, expect } = createRequire(import.meta.url)("@playwright/test");
const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const root = mkdtempSync(join(tmpdir(), "pilsner-folder-picker-"));
const home = join(root, "host");
const folder = join(root, "folder");
const regular = join(root, "registered");
const sameName = join(root, "second", "folder");
const env = { HOME: root, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8", TOKIO_WORKER_THREADS: "2" };
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
  cwd: root, env, encoding: "utf8", timeout: 30_000,
}));
const snapshot = () => JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
let browser;
let started = false;
try {
  for (const directory of [home, folder, regular]) mkdirSync(directory, { mode: 0o700 });
  mkdirSync(sameName, { recursive: true, mode: 0o700 });
  writeFileSync(join(folder, "keep.txt"), "Fixture folder contents.");
  mkdirSync(join(folder, "nested"));
  writeFileSync(join(folder, "nested", "child.txt"), "Nested folder contents.");
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"].map(name =>
      [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  started = true;
  cli("workspace", "create", regular);
  const endpoint = snapshot();
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext({ viewport: { width: 360, height: 800 }, locale: "en-US", isMobile: true, hasTouch: true });
  const { page } = await desktopOwner(context, endpoint, snapshot, cli);
  await page.goto("http://" + endpoint.listen);
  await page.getByRole("button", { name: "Open menu", exact: true }).click();
  await page.getByTestId("sidebar-global-new-workspace").filter({ visible: true }).first().click();
  await expect(page).toHaveURL(/\/new(?:\?.*)?$/);
  const picker = page.getByTestId("folder-workspace-picker");
  const button = (name) => picker.getByRole("button", { name, exact: true });
  async function openPicker() {
    await page.getByTestId("new-workspace-project-picker-trigger").click();
    await page.getByRole("button", { name: "Folder workspaces", exact: true }).click();
    await expect(picker).toBeVisible();
  }
  await openPicker();
  const cwd = picker.getByRole("textbox", { name: "Absolute folder path" });
  await cwd.fill(regular);
  await button("Open folder").click();
  await expect(picker.getByRole("alert")).toHaveText("This folder overlaps a registered project or workspace.");
  await cwd.fill(folder);
  await button("Open folder").click();
  await button("keep.txt").click();
  await expect(picker.getByText("Fixture folder contents.", { exact: true })).toBeVisible();
  await expect(cwd).toHaveCount(0);
  const name = picker.getByRole("textbox", { name: "Folder name" });
  await name.fill("Saved folder");
  await button("nested/").click();
  await expect(name).toHaveValue("Saved folder");
  await button("Up one folder").click();
  await button("Rename").click();
  await expect(name).not.toBeFocused();
  await button("All folders").click();
  const saved = button("Saved folder, " + folder);
  await expect(saved).toBeVisible();
  await cwd.fill(sameName);
  await button("Open folder").click();
  await name.fill("Saved folder");
  await button("Rename").click();
  await button("All folders").click();
  const sibling = button("Saved folder, " + sameName);
  await expect(sibling).toBeVisible();
  await expect(saved).toBeVisible();
  await button("Close").click();

  await page.reload();
  await openPicker();
  await saved.click();
  await button("Archive").click();
  await expect(saved).toHaveCount(0);
  await expect(sibling).toBeVisible();
  await cwd.fill(folder);
  await button("Open folder").click();
  await expect(picker.getByRole("alert")).toHaveText("This folder is archived. Restore it from the list below.");
  await button("Restore Saved folder, " + folder).click();
  await button("keep.txt").click();
  await expect(picker.getByText("Fixture folder contents.", { exact: true })).toBeVisible();
  assert.equal(cli("rpc", "project.list", "{}").length, 1);
  assert.equal(readFileSync(join(folder, "keep.txt"), "utf8"), "Fixture folder contents.");
  console.log("PASS: folder picker creation, preview, reload, rename, archive and restore without registration");
} finally {
  await browser?.close();
  if (started) cli("daemon", "stop");
  rmSync(root, { recursive: true, force: true });
}
