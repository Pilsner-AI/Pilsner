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
  app = await _electron.launch({executablePath:desktop,args:["--ozone-platform=x11"],
    env:{...env,PILSNER_DESKTOP_CLI:"/does-not-exist"},timeout:45000});
  const page = await app.firstWindow();
  await page.waitForFunction(() => Boolean(window.pilsnerLocalHost));
  const endpoint = JSON.parse(readFileSync(join(home,"runtime/endpoint.json"),"utf8"));
  assert.match(endpoint.listen,/^127\.0\.0\.1:\d+$/);
  assert.equal(await page.evaluate(() => window.__PASEO_INITIAL_DAEMON_CONNECTION__.listen),endpoint.listen);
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
