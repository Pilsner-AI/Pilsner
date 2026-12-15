const { execFileSync } = require("node:child_process");
const { copyFileSync, mkdirSync } = require("node:fs");
const path = require("node:path");

const workspace = path.resolve(__dirname, "../../..");
const args = process.argv.slice(2);
if (args.length && (args.length !== 2 || args[0] !== "--target")) {
  throw new Error("Usage: build-engine.cjs [--target Rust-target]");
}
const target = args[1];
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
const options = { cwd: workspace, encoding: "utf8" };
execFileSync(
  "cargo",
  ["build", "--locked", "--release", "-p", "pilsner-client-ffi", ...args],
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
  path.join(output, ...(target ? [target] : []), "release", file),
  path.join(resources, "pilsner-client-engine.node")
);
