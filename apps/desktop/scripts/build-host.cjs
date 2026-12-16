const { execFileSync } = require("node:child_process");
const { copyFileSync, mkdirSync } = require("node:fs");
const { join, resolve } = require("node:path");

const cwd = resolve(__dirname, "../../..");
const options = { cwd, encoding: "utf8" };
const packages = ["pilsner-cli", "pilsner-terminal-worker", "pilsner-mcp", "pilsner-automation"];
execFileSync("cargo", [
  "build", "--release", "--locked", ...packages.flatMap(name => ["-p", name]),
], { cwd, stdio: "inherit" });
const { target_directory } = JSON.parse(execFileSync(
  "cargo", ["metadata", "--no-deps", "--locked", "--format-version", "1"], options,
));
const bin = resolve(__dirname, "../resources/bin");
mkdirSync(bin, { recursive: true });
for (const name of packages) {
  const file = (name === "pilsner-cli" ? "pilsner" : name) + (process.platform === "win32" ? ".exe" : "");
  copyFileSync(join(target_directory, "release", file), join(bin, file));
}
