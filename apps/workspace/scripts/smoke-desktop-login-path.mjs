import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const { _electron } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [desktop] = process.argv.slice(2);
const root = mkdtempSync(join(tmpdir(), "pilsner-login-path-"));
const home = join(root,"daemon");
const workspace = join(root,"workspace");
const tools = join(root,"shell tools");
const proof = join(root,"provider-started.json");
const env = {...process.env,HOME:root,SHELL:"/usr/bin/zsh",ZDOTDIR:root,PATH:"/usr/bin:/bin",PILSNER_HOME:home,
  PILSNER_DESKTOP_LOCAL:"1",XDG_CONFIG_HOME:join(root,"config"),XDG_CACHE_HOME:join(root,"cache")};
delete env.PILSNER_DESKTOP_RENDERER;
const rust = join(dirname(desktop),"resources/bin/pilsner");
const cli = (...args) => JSON.parse(execFileSync(rust,["--home",home,"--json",...args],{env,timeout:20000,encoding:"utf8"}));
let app;
try {
  for (const path of [home,workspace,tools]) mkdirSync(path,{mode:0o700});
  writeFileSync(join(root,".zprofile"),`print -r -- fixture-login-noise\nexport PATH=${JSON.stringify(tools)}:$PATH\nexport BUILD_PROFILE=fixture\nexport API_TOKEN=synthetic-not-an-account\nexport NODE_OPTIONS=\"--max-old-space-size=128\"\nexport PILSNER_UNSHARED_FIXTURE=ignored\nexport EXTRA_ENDPOINT=https://fixture:password@invalid.example/\n`);
  const provider = fileURLToPath(new URL("./browser-provider-fixture.py",import.meta.url));
  writeFileSync(join(tools,"pilsner-shell-provider"),`#!/usr/bin/python3\nimport json, os, sys\nwith open(${JSON.stringify(proof)},"w") as f: json.dump({key:os.getenv(key) for key in ["PATH","BUILD_PROFILE","API_TOKEN","NODE_OPTIONS","PILSNER_UNSHARED_FIXTURE","EXTRA_ENDPOINT"]},f)\nos.execv(sys.executable,[sys.executable,"-B",${JSON.stringify(provider)},${JSON.stringify(root)},*sys.argv[1:]])\n`,{mode:0o700});
  writeFileSync(join(home,"config.json"),JSON.stringify({listen:"127.0.0.1:0",providers:{
    ...Object.fromEntries(["claude","copilot","omp","opencode","pi"].map(name=>[name,{disabled:true,probe:false}])),
    codex:{command:"pilsner-shell-provider",probe:false,models:[{id:"fixture"}],defaultModel:"fixture"},
  }}),{mode:0o600});
  app = await _electron.launch({executablePath:desktop,args:["--ozone-platform=x11"],env,timeout:45000});
  const page = await app.firstWindow();
  await page.waitForFunction(() => Boolean(window.pilsnerLocalHost));
  const ws = cli("workspace","create",workspace);
  const agent = cli("run","--workspace",ws.id,"--provider","codex","--no-wait","Fixture shell discovery");
  cli("wait",agent.id,"--timeout","15s");
  const captured = JSON.parse(readFileSync(proof,"utf8"));
  assert.equal(captured.PATH.split(":")[0],tools);
  assert.equal(captured.BUILD_PROFILE,"fixture");
  for (const key of ["API_TOKEN","NODE_OPTIONS","PILSNER_UNSHARED_FIXTURE","EXTRA_ENDPOINT"]) assert.equal(captured[key],null,key);
  console.log("PASS: packaged Desktop imported the login environment and withheld runtime overrides and secrets");
} finally {
  await app?.close();
  try { cli("daemon","stop"); } catch {}
  rmSync(root,{recursive:true,force:true});
}
