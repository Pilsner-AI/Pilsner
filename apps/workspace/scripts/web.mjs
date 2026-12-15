import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

import "./build-engine.mjs";
const [mode, ...arguments_] = process.argv.slice(2);
const commands = new Map([
  ["start", ["run", "web:expo", "--workspace=@getpaseo/app"]],
  ["export", ["run", "build:web", "--workspace=@getpaseo/app"]],
]);
if (!commands.has(mode)) throw new Error("Expected start or export.");
const npm = process.platform === "win32" ? "npm.cmd" : "npm";
const root = fileURLToPath(new URL("../", import.meta.url));
const env = { ...process.env, EXPO_NO_TELEMETRY: "1", EXPO_OFFLINE: "1" };
if (mode === "start") {
  const build = spawnSync(npm, ["run", "build:app-deps"], { cwd: root, env, stdio: "inherit" });
  if (build.error) throw build.error;
  if (build.status !== 0) process.exit(build.status ?? 1);
}
const result = spawnSync(npm, [...commands.get(mode), "--", ...arguments_], {
  cwd: root,
  env,
  stdio: "inherit",
});
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
