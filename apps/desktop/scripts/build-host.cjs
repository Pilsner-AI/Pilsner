const { execFileSync } = require("node:child_process");
const { copyFileSync, mkdirSync, rmSync } = require("node:fs");
const { join, resolve } = require("node:path");
const { cargoTarget, releaseDir, releaseEnvironment } = require("./cargo-target.cjs");
const { helper, supportsDebugWorker } = require("./package-debug-worker.cjs");

const cwd = resolve(__dirname, "../../..");
const target = cargoTarget(process.argv.slice(2), process.env.CARGO_BUILD_TARGET);
const windows = target ? target.includes("-windows-") : process.platform === "win32";
const options = { cwd, encoding: "utf8", env: releaseEnvironment(cwd) };
const effectiveTarget = target ??
  /^host: (\S+)$/m.exec(execFileSync("rustc", ["--version", "--verbose"], options))?.[1];
const buildDebugWorker = supportsDebugWorker(effectiveTarget);
const buildArgs = ["build", "--release", "--locked", ...(target ? ["--target", target] : [])];
const packages = ["pilsner-cli", "pilsner-terminal-worker", "pilsner-mcp", "pilsner-automation"];
execFileSync("cargo", [
  ...buildArgs, ...packages.flatMap(name => ["-p", name]),
], { ...options, stdio: "inherit" });
if (buildDebugWorker) {
  execFileSync("cargo", [...buildArgs, "-p", "pilsner-runtime", "--bin", helper],
    { ...options, stdio: "inherit" });
}
const { target_directory } = JSON.parse(execFileSync(
  "cargo", ["metadata", "--no-deps", "--locked", "--format-version", "1"], options,
));
const bin = resolve(__dirname, "../resources/bin");
mkdirSync(bin, { recursive: true });
for (const name of packages) {
  const file = (name === "pilsner-cli" ? "pilsner" : name) + (windows ? ".exe" : "");
  copyFileSync(join(releaseDir(target_directory, target), file), join(bin, file));
}
const stagedHelper = join(bin, helper);
if (buildDebugWorker) {
  copyFileSync(join(releaseDir(target_directory, target), helper), stagedHelper);
} else {
  // A previous target may have staged this optional companion.
  rmSync(stagedHelper, { force: true });
}
