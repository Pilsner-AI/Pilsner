import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [desktop, binary] = process.argv.slice(2);
assert.ok(desktop && binary && process.platform === "linux", "Pass the packaged Desktop and its CLI");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-open-location-"));
const home = join(root, "host");
const env = { ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data") };
delete env.PILSNER_DESKTOP_RENDERER;
let app;
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  app = await _electron.launch({ executablePath: desktop, args: ["--ozone-platform=x11"], env });
  const page = await app.firstWindow({ timeout: 90_000 });
  await page.waitForFunction(() => Boolean(window.pilsnerLocalHost));
  try {
    for (const [width, height, explorer, pullRequest, service] of [
      [1440, 900, "On the side", "Explorer sidebar", "In Pilsner"],
      [390, 844, "Main panel", "On the side", "External browser"],
    ]) {
      await page.setViewportSize({ width, height });
      await page.goto("pilsner-app://workspace/settings/chat");
      await page.getByText("Open location", { exact: true }).waitFor();
      const choices = [
        ["Clicking a file in the Explorer sidebar", explorer],
        ["Clicking a pull request in the Explorer sidebar", pullRequest],
        ["Clicking a script's service URL", service],
      ];
      for (const [label, destination] of choices) {
        const selected = page.getByRole("button", { name: label + ": " + destination, exact: true });
        if (!(await selected.isVisible())) {
          await page.getByRole("button", { name: new RegExp("^" + label.replace(/[.*+?^{}()|[\]\\]/g, "\\$&") + ":") }).click();
          await page.getByRole("menuitem", { name: destination, exact: true }).click();
        }
        await selected.waitFor();
      }
      await page.reload();
      for (const [label, destination] of choices) {
        await page.getByRole("button", { name: label + ": " + destination, exact: true }).waitFor();
      }
      console.log("PASS: packaged Open location choices persisted at " + width + "px.");
    }
  } catch (error) {
    console.error(page.url(), (await page.locator("body").ariaSnapshot()).slice(0, 6500));
    throw error;
  }
} finally {
  await app?.close();
  spawnSync(binary, ["--home", home, "daemon", "stop"], { env, timeout: 15_000 });
  rmSync(root, { recursive: true, force: true });
}
