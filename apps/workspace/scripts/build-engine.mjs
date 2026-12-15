import { execFileSync } from "node:child_process";
import { copyFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
const cwd = fileURLToPath(new URL("../../../", import.meta.url));
const opts = {cwd,encoding:"utf8"};
execFileSync("cargo",["build","--locked","-p","pilsner-client-engine","--release","--target","wasm32-unknown-unknown"],{...opts,stdio:"inherit"});
const target = JSON.parse(execFileSync("cargo",["metadata","--no-deps","--format-version","1"],opts)).target_directory;
copyFileSync(join(target,"wasm32-unknown-unknown","release","pilsner_client_engine.wasm"),
  fileURLToPath(new URL("../packages/app/public/pilsner-engine.wasm",import.meta.url)));
