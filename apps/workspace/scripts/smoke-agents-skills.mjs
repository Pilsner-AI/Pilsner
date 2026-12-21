// Exercise skill settings on a real daemon with a disposable desktop owner.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync,
  statSync, utimesSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, expect } from "@playwright/test";
import { desktopOwner } from "./test-support/desktop-owner.mjs";

const binary = resolve(process.argv[2]);
const web = resolve(process.env.PILSNER_WEB_DIST ??
  fileURLToPath(new URL("../packages/app/dist", import.meta.url)));
const catalog = ["pilsner", "pilsner-advisor", "pilsner-committee", "pilsner-handoff", "pilsner-help"];
const selected = catalog.slice(1, 3);
const removed = catalog.filter(skill => !selected.includes(skill));
const destinations = [".agents/skills", ".claude/skills", ".gemini/config/skills"];

const root = mkdtempSync(join(tmpdir(), "pilsner-skills-ui-"));
const osHome = join(root, "os-home");
const daemonHome = join(root, "pilsner");
const paseoHome = join(root, "paseo");
const skillRoots = destinations.map(dir => join(osHome, dir));
const endpointFile = join(daemonHome, "runtime/endpoint.json");
const legacyFiles = [
  [join(paseoHome, "config.json"), '{ "sentinel": "synthetic Paseo home" }\n'],
  [join(paseoHome, "skill-selection.json"), '{"selection":{"mode":"custom","skills":["paseo-help"]}}\n'],
];
const snapshot = () => JSON.parse(readFileSync(endpointFile, "utf8"));
const env = {
  PATH: "/usr/bin:/bin", HOME: osHome, PILSNER_HOME: daemonHome, PASEO_HOME: paseoHome,
  TMPDIR: root, LANG: "C.UTF-8",
};
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", daemonHome, "--json", ...args], {
  cwd: root, encoding: "utf8", env, timeout: 45000,
}));

function assertInstalled(expected) {
  for (const dir of skillRoots) {
    assert.deepEqual(existsSync(dir) ? readdirSync(dir).sort() : [], expected, dir);
  }
  for (const skill of expected) {
    const copies = skillRoots.map(dir => {
      const file = join(dir, skill, "SKILL.md");
      assert.ok(lstatSync(file).isFile(), file);
      const contents = readFileSync(file, "utf8");
      assert.ok(contents.includes(skill), file);
      return contents;
    });
    assert.equal(new Set(copies).size, 1, skill + " differs across providers");
  }
}

let browser;
try {
  for (const dir of [osHome, daemonHome, paseoHome]) mkdirSync(dir, { mode: 0o700 });
  for (const [file, contents] of legacyFiles) {
    writeFileSync(file, contents, { mode: 0o600 });
    // An old access time makes a file read observable on the fixture's relatime mount.
    utimesSync(file, new Date("2000-01-01T00:00:00Z"), statSync(file).mtime);
  }
  const legacyAccessTimes = legacyFiles.map(([file]) => statSync(file).atimeMs);
  writeFileSync(join(daemonHome, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["codex", "claude", "copilot", "omp", "opencode", "pi"]
      .map(provider => [provider, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  cli("daemon", "start", "--web", web);
  const project = join(root, "project");
  mkdirSync(project);
  cli("workspace", "create", project);
  const endpoint = snapshot();
  assert.match(endpoint.listen, /^127\.0\.0\.1:[1-9]\d*$/);

  browser = await chromium.launch({ channel: "chrome", headless: true, env });
  const context = await browser.newContext({
    viewport: { width: 1380, height: 900 }, locale: "en-US", serviceWorkers: "block",
  });
  const { page, ticketCount } = await desktopOwner(context, endpoint, snapshot, cli);
  let migrations = 0;
  page.on("websocket", socket => socket.on("framesent", ({ payload }) => {
    if (typeof payload === "string" && payload.startsWith("{") &&
        JSON.parse(payload).message?.type === "agent.skills.import_legacy_selection.request") {
      migrations++;
    }
  }));
  page.setDefaultTimeout(15000);
  await page.goto("http://" + endpoint.listen + "/settings/hosts/" +
    encodeURIComponent(endpoint.serverId) + "/tools");

  const card = page.getByTestId("host-agent-skills-card");
  const installation = card.getByTestId("host-agent-skills-toggle");
  const choose = card.getByTestId("host-agent-skills-choose");
  const sheet = page.getByTestId("skill-selection-sheet");
  const all = page.getByTestId("skill-selection-all");
  const skillChoice = name => page.getByTestId("skill-selection-choice-" + name);
  const save = page.getByTestId("skill-selection-save");
  const open = async () => {
    await choose.click();
    await expect(sheet).toBeVisible();
  };
  const confirm = async (button, accept) => {
    const confirmation = page.waitForEvent("dialog");
    const click = button.click();
    const dialog = await confirmation;
    const message = dialog.message();
    if (accept) await dialog.accept();
    else await dialog.dismiss();
    await click;
    return message;
  };

  await expect(card).toBeVisible({ timeout: 20000 });
  assert.ok(ticketCount() > 0, "The renderer did not authenticate through a desktop ticket");
  for (const dir of destinations) await expect(card).toContainText("~/" + dir);
  await expect(card).toContainText("Edited files and files you added are preserved.");
  await expect(page.locator('a[href="https://paseo.sh/docs/skills"]')).toHaveCount(0);
  await expect(installation).toHaveAttribute("aria-checked", "false");
  await open();
  await expect(all).toHaveAttribute("aria-checked", "true");
  const choices = page.getByTestId("skill-selection-list-card").getByRole("switch");
  await expect(choices).toHaveCount(catalog.length);
  for (const skill of catalog) await expect(skillChoice(skill)).toHaveAttribute("aria-checked", "true");
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(sheet).toBeHidden();
  assert.ok(skillRoots.every(dir => !existsSync(dir)), "Opening settings created provider directories");

  await installation.click();
  await expect(installation).toHaveAttribute("aria-checked", "true");
  assertInstalled(catalog);

  await open();
  await all.click();
  for (const skill of removed) await skillChoice(skill).click();
  const decline = await confirm(save, false);
  assert.match(decline, /Remove the managed copies of/);
  assert.match(decline, /Edited files and files you added are preserved/);
  for (const skill of removed) assert.ok(decline.includes(skill), skill);
  await expect(sheet).toBeVisible();
  assertInstalled(catalog);

  assert.equal(await confirm(save, true), decline);
  await expect(sheet).toBeHidden();
  await expect(installation).toHaveAttribute("aria-checked", "true");
  assertInstalled(selected);

  assert.match(await confirm(installation, true), /Your selection and any edited or unowned files are preserved/);
  await expect(installation).toHaveAttribute("aria-checked", "false");
  assertInstalled([]);

  await page.reload();
  await open();
  await expect(all).toHaveAttribute("aria-checked", "false");
  for (const skill of selected) await expect(skillChoice(skill)).toHaveAttribute("aria-checked", "true");
  for (const skill of removed) await expect(skillChoice(skill)).toHaveAttribute("aria-checked", "false");
  assertInstalled([]);

  assert.equal(migrations, 0, "The renderer called legacy migration");
  assert.ok(!existsSync(join(osHome, ".codex")), "The daemon created a .codex directory");
  assert.deepEqual(readdirSync(paseoHome).sort(), ["config.json", "skill-selection.json"]);
  for (const [index, [file, contents]] of legacyFiles.entries()) {
    assert.equal(statSync(file).atimeMs, legacyAccessTimes[index], file + " was read");
    assert.equal(readFileSync(file, "utf8"), contents, file + " was changed");
  }
  console.log("PASS: owner skill settings, bundled catalog, explicit install, removal confirmation, uninstall and persisted selection");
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
