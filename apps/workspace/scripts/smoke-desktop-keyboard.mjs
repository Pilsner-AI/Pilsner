import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable, binary] = process.argv.slice(2);
assert.ok(executable && binary, "Pass the unpacked Desktop executable and Rust CLI");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-keyboard-"));
const env = {
  ...process.env, PILSNER_DESKTOP_LOCAL: "1", PILSNER_HOME: join(root, "host"),
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
let app;
try {
  mkdirSync(env.PILSNER_HOME, { mode: 0o700 });
  writeFileSync(join(env.PILSNER_HOME, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  await page.getByTestId("sidebar-search").waitFor();
  await page.keyboard.press("Control+k");
  const panel = page.getByTestId("command-center-panel");
  const search = panel.getByTestId("command-center-input");
  await search.waitFor();
  await page.waitForFunction(() => document.activeElement?.dataset.testid === "command-center-input");
  await page.keyboard.press("q");
  assert.equal(await search.inputValue(), "q");
  await page.keyboard.press("Control+z");
  await page.waitForFunction(() => document.activeElement?.value === "");
  await page.keyboard.type("retained");
  await page.keyboard.press("Tab");
  assert.equal(await search.inputValue(), "retained");
  assert.equal(await search.evaluate(el => el === document.activeElement), true);
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  console.log("PASS: the command center claims Tab, keeps its editable input, delivers native Ctrl+Z and closes on Escape.");
} finally {
  if (app) await app.close();
  try { execFileSync(binary, ["--home", env.PILSNER_HOME, "daemon", "stop"], { env, timeout: 15000 }); } catch {}
  rmSync(root, { recursive: true, force: true });
}
