import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { _electron } from "playwright";
import { WebSocket } from "ws";

const [desktop, cli, mode] = process.argv.slice(2);
assert.ok(desktop && cli, "Pass a disposable packaged Desktop and its Rust CLI");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-diagnostics-"));
const home = join(root, "host");
const config = join(root, "config");
const password = randomBytes(16).toString("hex");
const env = {
  ...process.env, HOME: root, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: config, XDG_CACHE_HOME: join(root, "cache"), XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const profile = join(config, "Pilsner", "profiles", createHash("sha256").update(home).digest("hex"));
const legacyFile = join(profile, "skill-selection.json");
const selection = { mode: "custom", skills: [
  "paseo", "paseo-advisor", "paseo-committee", "paseo-handoff", "paseo-help", "paseo-loop", "paseo-plugin",
] };
const installed = join(root, ".claude", "skills");
const retiredFile = join(installed, "paseo-loop", "SKILL.md");
const retiredInstructions = "Disposable user instructions\n";
const legacy = JSON.stringify({ version: 1, selection });
const providers = Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
  .map(name => [name, { disabled: true, probe: false }]));

async function skillsRequest(listen, auth, type, fields = {}) {
  const socket = new WebSocket("ws://" + listen + "/ws");
  try {
    await once(socket, "open");
    const messages = [];
    socket.on("message", raw => messages.push(JSON.parse(raw.toString()).message));
    socket.send(JSON.stringify({
      type: "hello", clientType: "cli", clientId: "desktop229-skills",
      protocolVersion: 1, auth,
    }));
    socket.send(JSON.stringify({
      type: "session", message: { type, requestId: "desktop229", ...fields },
    }));
    for (let attempt = 0; attempt < 100; attempt++) {
      const reply = messages.find(message => message?.payload?.requestId === "desktop229");
      if (reply) return reply;
      await delay(25);
    }
    throw new Error("No skill settings reply");
  } finally {
    socket.close();
  }
}

let electron;
try {
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(profile, { recursive: true, mode: 0o700 });
  writeFileSync(legacyFile, legacy, { mode: 0o600 });
  mkdirSync(join(installed, "paseo-loop"), { recursive: true, mode: 0o700 });
  writeFileSync(retiredFile, retiredInstructions, { mode: 0o600 });
  const passwordFile = join(home, "password");
  writeFileSync(passwordFile, password, { mode: 0o600 });
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers, passwordFile }), { mode: 0o600 });
  electron = await _electron.launch({ executablePath: desktop, args: ["--ozone-platform=x11"], env, timeout: 45_000 });
  const page = await electron.firstWindow({ timeout: 45_000 });
  await page.locator("#root").waitFor();
  assert.equal(await electron.evaluate(({ app }) => app.getPath("userData")), profile);
  assert.equal(readFileSync(legacyFile, "utf8"), legacy);
  console.log("PASS: packaged startup left the disposable legacy profile unchanged");

  if (mode !== "--skills-only") {
    const diagnostic = await electron.evaluate(async ({ BrowserWindow, Menu, powerMonitor, session }) => {
      const win = BrowserWindow.getAllWindows()[0];
      const devtools = Menu.getApplicationMenu().items.flatMap(item => item.submenu?.items ?? [])
        .find(item => item.role?.toLowerCase() === "toggledevtools");
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error("DevTools did not open")), 5000);
        win.webContents.once("devtools-opened", () => {
          clearTimeout(timer);
          resolve();
        });
        if (!devtools) throw new Error("Missing built-in DevTools menu role");
        win.webContents.openDevTools({ mode: "detach" });
      });
      return {
        opened: win.webContents.isDevToolsOpened(),
        lock: powerMonitor.listenerCount("lock-screen"),
        unlock: powerMonitor.listenerCount("unlock-screen"),
        extensions: session.defaultSession.extensions.getAllExtensions().length,
      };
    });
    assert.deepEqual(diagnostic, { opened: true, lock: 0, unlock: 0, extensions: 0 });
    await electron.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].webContents.closeDevTools());
    console.log("PASS: packaged Linux opens built-in Chromium DevTools without loading extensions or a macOS power hook");
  }

  const { listen } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
  const token = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  const method = "agent.skills.import_legacy_selection";
  const fromProfile = JSON.parse(readFileSync(legacyFile, "utf8")).selection;
  const denied = await skillsRequest(listen, { kind: "password", password }, method + ".request", {
    selection: fromProfile,
  });
  assert.equal(denied.payload.code, "forbidden", JSON.stringify(denied));
  const owner = { kind: "localCredential", token };
  const invalid = await skillsRequest(listen, owner, method + ".request", {
    selection: { mode: "custom", skills: ["paseo", "unknown-legacy-skill"] },
  });
  assert.equal(invalid.type, "rpc_error", JSON.stringify(invalid));
  assert.equal(invalid.payload.code, "skill_operation_failed", JSON.stringify(invalid));
  assert.equal(existsSync(join(home, "skills.json")), false);
  const result = await skillsRequest(listen, owner, method + ".request", { selection: fromProfile });
  assert.equal(result.type, method + ".response", JSON.stringify(result));
  assert.equal(result.payload.imported, true);
  assert.deepEqual(result.payload.selection, { mode: "custom", skills: [
    "pilsner", "pilsner-advisor", "pilsner-committee", "pilsner-handoff", "pilsner-help",
  ] });
  const status = await skillsRequest(listen, owner, "agent.skills.get_status.request");
  assert.deepEqual(status.payload.selection, result.payload.selection);
  assert.deepEqual(status.payload.installed, []);
  assert.ok(status.payload.preserved.includes("paseo-loop"));
  assert.equal(readFileSync(retiredFile, "utf8"), retiredInstructions);
  const replay = await skillsRequest(listen, owner, method + ".request", { selection: { mode: "all" } });
  assert.equal(replay.payload.imported, false);
  assert.deepEqual(replay.payload.selection, result.payload.selection);
  assert.equal(readFileSync(legacyFile, "utf8"), legacy);
  console.log("PASS: explicit owner import mapped all current bundled names, omitted retired skills, preserved files, and refused unknown names and overwrite");
} finally {
  if (electron) await electron.close();
  try { execFileSync(cli, ["--home", home, "daemon", "stop"], { env, timeout: 10_000, stdio: "ignore" }); } catch {}
  rmSync(root, { recursive: true, force: true });
}
