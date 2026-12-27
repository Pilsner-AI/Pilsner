import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, readlink, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const { _electron } = createRequire(import.meta.url)(process.env.PILSNER_PLAYWRIGHT_MODULE ?? "playwright");
const [executable] = process.argv.slice(2);
assert.equal(process.platform, "linux");
const root = await mkdtemp(join(tmpdir(), "pilsner-cli-install-"));
const env = {...process.env, HOME:root, SHELL:"/bin/bash", PATH:"/usr/bin:/bin", XDG_CONFIG_HOME:join(root,"config"),
  XDG_CACHE_HOME:join(root,"cache"), PILSNER_HOME:join(root,"daemon"), PILSNER_DESKTOP_LOCAL:"0"};
delete env.PILSNER_DESKTOP_RENDERER;
const bin = join(root,".local/bin/pilsner");
const shell = join(root,".bashrc");
let app;
try {
  await writeFile(shell, "# A note mentioning .local/bin\nexport FIXTURE_RC=retained\n");
  app = await _electron.launch({executablePath:executable,args:["--ozone-platform=x11"],env,timeout:45000});
  const page = await app.firstWindow();
  await page.waitForFunction(() => Boolean(window.paseoDesktop?.invoke));
  const invoke = command => page.evaluate(command => window.paseoDesktop.invoke(command), command);
  assert.deepEqual(await invoke("get_cli_install_status"), {installed:false});
  await mkdir(dirname(bin), {recursive:true});
  await writeFile(bin, "foreign user file", {mode:0o700});
  await assert.rejects(invoke("install_cli"), /different pilsner command/);
  assert.deepEqual(await invoke("uninstall_cli"), {installed:false});
  assert.equal(await readFile(bin,"utf8"), "foreign user file");
  assert.doesNotMatch(await readFile(shell,"utf8"), /# Added by Pilsner/);
  await rm(bin);

  for (let i=0; i<2; i++) assert.deepEqual(await invoke("install_cli"), {installed:true});
  assert.equal(await readlink(bin), join(dirname(executable),"resources/bin/pilsner"));
  assert.match(execFileSync("/bin/bash",["--noprofile","--norc","-c",'source "$HOME/.bashrc"; command -v pilsner; pilsner --version'],{env,encoding:"utf8"}), /\.local\/bin\/pilsner\npilsner /);
  const configured = await readFile(shell,"utf8");
  assert.equal(configured.match(/# Added by Pilsner/g).length, 1);
  assert.match(configured,/export FIXTURE_RC=retained/);
  assert.deepEqual(await invoke("uninstall_cli"), {installed:false});
  await assert.rejects(readlink(bin), {code:"ENOENT"});
  assert.equal(await readFile(shell,"utf8"), configured);
  console.log("PASS: packaged Pilsner CLI install, shell PATH, idempotent removal, and foreign file preservation");
} finally {
  await app?.close();
  await rm(root,{recursive:true,force:true});
}
