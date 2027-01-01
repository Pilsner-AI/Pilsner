const { execFileSync } = require("node:child_process");
const { copyFileSync, mkdirSync } = require("node:fs");
const path = require("node:path");
const { cargoTarget, releaseDir, releaseEnvironment } = require("./cargo-target.cjs");

const workspace = path.resolve(__dirname, "../../..");
const target = cargoTarget(process.argv.slice(2), process.env.CARGO_BUILD_TARGET);
const platform = target
  ? target.includes("windows")
    ? "win32"
    : target.includes("darwin")
    ? "darwin"
    : "linux"
  : process.platform;
const file =
  platform === "win32"
    ? "pilsner_client_ffi.dll"
    : platform === "darwin"
    ? "libpilsner_client_ffi.dylib"
    : "libpilsner_client_ffi.so";
const options = { cwd: workspace, encoding: "utf8", env: releaseEnvironment(workspace) };
execFileSync(
  "cargo",
  ["build", "--locked", "--release", "-p", "pilsner-client-ffi", ...(target ? ["--target", target] : [])],
  { ...options, stdio: "inherit" }
);
const { target_directory: output } = JSON.parse(
  execFileSync(
    "cargo",
    ["metadata", "--no-deps", "--format-version", "1"],
    options
  )
);
const resources = path.resolve(__dirname, "../resources");
mkdirSync(resources, { recursive: true });
copyFileSync(
  path.join(releaseDir(output, target), file),
  path.join(resources, "pilsner-client-engine.node")
);
