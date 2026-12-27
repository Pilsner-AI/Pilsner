import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const [desktop, development] = process.argv.slice(2);
const root = mkdtempSync(join(tmpdir(), "pilsner-native-entry-"));
const { _electron } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const rust = join(dirname(desktop), "resources/bin/pilsner");
const home = join(root, "local daemon home");
const env = {...process.env, HOME:root, PILSNER_HOME:home, XDG_CONFIG_HOME:join(root,"config"),
  XDG_CACHE_HOME:join(root,"cache"), PILSNER_DESKTOP_LOCAL:"1"};
delete env.PILSNER_DESKTOP_RENDERER;
const invoke = (exec, args, custom = {}) => spawnSync(exec, args, {env:{...env,...custom}, encoding:"utf8",timeout:25000});
let app;
try {
  const direct = invoke(rust,["--version"]);
  const packaged = invoke(desktop,["--no-sandbox","--ozone-platform=x11","--pilsner-cli","--version"],{PILSNER_DESKTOP_CLI:"/does-not-exist"});
  assert.equal(packaged.status,0,packaged.stderr);
  assert.equal(packaged.stdout,direct.stdout);
  const invalid = invoke(desktop,["--no-sandbox","--ozone-platform=x11","--pilsner-cli","nonexistent-argument"]);
  assert.equal(invalid.status,invoke(rust,["nonexistent-argument"]).status);
  assert.match(invalid.stderr,/nonexistent-argument/);
  const require = createRequire(import.meta.url);
  const module = require(join(development,"native-entry.cjs"));
  assert.throws(() => module.executable({packaged:false, override:"relative"}),/absolute/);
  assert.equal(module.argumentsForCli(["electron", "project folder"],false),null);
  const wrapper = join(root,"fixture entry");
  const audit = join(root,"invocation.json");
  writeFileSync(wrapper,`#!/usr/bin/python3\nimport json, os, sys\nwith open(${JSON.stringify(audit)}, "w") as audit: json.dump(sys.argv[1:], audit)\nos.execv(${JSON.stringify(rust)}, [${JSON.stringify(rust)}, *sys.argv[1:]])\n`,{mode:0o700});
  mkdirSync(home,{mode:0o700});
  writeFileSync(join(home,"config.json"),JSON.stringify({listen:"127.0.0.1:0",providers:
    Object.fromEntries(["codex","claude","copilot","omp","opencode","pi"].map(name=>[name,{disabled:true,probe:false}]))}),{mode:0o600});
  const { startDesktopBridge } = require(join(development,"stdio-bridge.cjs"));
  const bridge = await startDesktopBridge({binary:module.executable({packaged:false,override:wrapper}),home,listen:"127.0.0.1:0"});
  try {
    assert.deepEqual(JSON.parse(readFileSync(audit,"utf8")),["--home",home,"daemon","desktop-bridge","--listen","127.0.0.1:0"]);
    assert.match(bridge.listen,/^127\.0\.0\.1:\d+$/);
  } finally { await bridge.close(); }
  const { profilePath } = require(join(development, "window-state.cjs"));
  const profile = profilePath(env.XDG_CONFIG_HOME, home, join(root, ".pilsner"));
  const legacyPath = join(profile, "skill-selection.json");
  const legacySelection = '{"selection":{"mode":"custom","skills":["disposable-fixture-skill"]}}';
  mkdirSync(profile, { recursive: true, mode: 0o700 });
  writeFileSync(legacyPath, legacySelection, { mode: 0o600 });
  app = await _electron.launch({executablePath:desktop,args:["--ozone-platform=x11"],cwd:root,
    env:{...env,PILSNER_HOME:"./local daemon home",PILSNER_DESKTOP_CLI:"/does-not-exist"},timeout:45000});
  const page = await app.firstWindow({ timeout: 90000 });
  await page.waitForFunction(() => Boolean(window.pilsnerLocalHost));
  const endpoint = JSON.parse(readFileSync(join(home,"runtime/endpoint.json"),"utf8"));
  assert.match(endpoint.listen,/^127\.0\.0\.1:\d+$/);
  assert.equal(await page.evaluate(() => window.__PASEO_INITIAL_DAEMON_CONNECTION__.listen),endpoint.listen);
  const cliStatus = invoke(rust, ["--home", home, "daemon", "status"]);
  assert.equal(cliStatus.status, 0, cliStatus.stderr);
  const scopedStatus = await page.evaluate(async () => {
    const call = () => window.paseoDesktop.invoke("cli_daemon_status");
    return Promise.all([call(), call()]);
  });
  assert.deepEqual(scopedStatus, [cliStatus.stdout.trimEnd(), cliStatus.stdout.trimEnd()]);
  await assert.rejects(page.evaluate(() => window.paseoDesktop.invoke("cli_daemon_status", {
    args: ["daemon", "stop"], home: "/disposable-other-home",
  })), /Local daemon status is unavailable/);
  for (const command of ["read_legacy_skill_selection", "delete_legacy_skill_selection"]) {
    await assert.rejects(page.evaluate(command => window.paseoDesktop.invoke(command), command),
      /Desktop settings command unavailable/);
  }
  assert.equal(readFileSync(legacyPath, "utf8"), legacySelection);
  const boundary = await app.evaluate(async ({ app: electronApp, BrowserWindow, session }, url) => {
    const ephemeral = new BrowserWindow({
      show: false,
      webPreferences: {
        sandbox: true,
        contextIsolation: true,
        preload: electronApp.getAppPath() + "/preload.cjs",
        additionalArguments: ["--pilsner-navigation"],
      },
    });
    try {
      await ephemeral.loadURL(url);
      const denial = await ephemeral.webContents.executeJavaScript(
        'window.paseoDesktop.invoke("cli_daemon_status").then(() => "authorized", error => error.message)',
      );
      return {
        denial,
        extensions: session.defaultSession.extensions.getAllExtensions().map(extension => extension.id),
      };
    } finally {
      ephemeral.destroy();
    }
  }, page.url());
  assert.match(boundary.denial, /Desktop settings request refused/);
  assert.deepEqual(boundary.extensions, []);
  console.log("PASS: fixed native CLI status is scoped to the selected daemon and rejects overrides and unregistered renderers");
  console.log("PASS: packaged Desktop leaves the legacy skill file intact and loads no DevTools extension");
  await app.close();
  app = undefined;
  const after = invoke(rust,["--home",home,"--json","daemon","status"]);
  assert.equal(after.status,0,after.stderr);
  console.log("PASS: packaged Rust passthrough, absolute development override, isolated runtime endpoint, and daemon lifetime");
} finally {
  await app?.close();
  invoke(rust,["--home",home,"daemon","stop"]);
  rmSync(root,{recursive:true,force:true});
}
