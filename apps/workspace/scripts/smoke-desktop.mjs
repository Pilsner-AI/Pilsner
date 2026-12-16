// Exercise the actual Pilsner main process, preload and Rust addon in one fresh profile.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import { startWorkspaceServer } from "./serve-web.mjs";

const { _electron } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const desktop = fileURLToPath(new URL("../../desktop/", import.meta.url));
const root = fileURLToPath(new URL("../packages/app/dist/", import.meta.url));
const profile = await mkdtemp(join(tmpdir(), "pilsner-electron-"));
let application;
let server;
try {
  server = await startWorkspaceServer(root);
  const origin = "http://127.0.0.1:" + server.address().port;
  application = await _electron.launch({
    executablePath: process.env.PILSNER_ELECTRON_PATH,
    args: [desktop],
    env: {
      ...process.env,
      XDG_CONFIG_HOME: profile,
      XDG_CACHE_HOME: join(profile, "cache"),
      PILSNER_DESKTOP_RENDERER: origin,
    },
    timeout: 30000,
  });
  const window = await application.firstWindow();
  await window.waitForURL(origin + "/**");
  await window.locator("#root").waitFor({ state: "visible", timeout: 30000 });
  assert.equal(await window.evaluate(() => "pilsnerLocalHost" in window), false);
  assert.equal(await window.evaluate(() => "__PASEO_INITIAL_DAEMON_CONNECTION__" in window), false);
  const settings = await application.evaluate(({ BrowserWindow }) => {
    const { nodeIntegration, contextIsolation, sandbox } =
      BrowserWindow.getAllWindows()[0].webContents.getLastWebPreferences();
    return { nodeIntegration, contextIsolation, sandbox };
  });
  assert.deepEqual(settings, { nodeIntegration: false, contextIsolation: true, sandbox: true });
  const inspect = async () => window.evaluate(async () => {
    const engine = window.pilsnerNativeProjection;
    const input = ["A", "B"].map((text, i) => ({
      seqStart: i + 1, seqEnd: i + 1, provider: "codex", collapsed: [],
      sourceSeqRanges: [{ startSeq: i + 1, endSeq: i + 1 }],
      item: { type: "assistant_message", text },
    }));
    return {
      // Metro provides browser-side process/require shims; neither should expose Node.
      exposed: !!window.process?.versions?.node || !!window.require?.resolve?.paths,
      version: engine?.version,
      text: JSON.parse(await engine.timeline(JSON.stringify(input)))[0].item.text,
      released: JSON.parse(engine.workspace(JSON.stringify({ kind: "release", id: 17 }))),
    };
  });
  const expected = { exposed: false, version: 1, text: "AB", released: true };
  assert.deepEqual(await inspect(), expected);
  await window.reload();
  await window.locator("#root").waitFor({ state: "visible" });
  assert.deepEqual(await inspect(), expected);
  assert.equal(await application.evaluate(({ app }) => app.getName()), "Pilsner");
  console.log("PASS: Electron launched Pilsner, rendered the workspace and ran native projections before and after reload.");
} finally {
  await application?.close();
  server?.closeAllConnections();
  server?.close();
  await rm(profile, { recursive: true, force: true });
}
