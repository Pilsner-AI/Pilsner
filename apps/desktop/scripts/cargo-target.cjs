const { join } = require("node:path");

function macTarget(arch) {
  if (arch === "arm64") return "aarch64-apple-darwin";
  if (arch === "x64") return "x86_64-apple-darwin";
  throw new Error("Unsupported macOS architecture: " + arch);
}

function cargoTarget(args, configured) {
  if (args.length !== 0 && (args.length !== 2 || args[0] !== "--target")) {
    throw new Error("Pass no target or --target RUST-TRIPLE");
  }
  const target = args[1] ?? configured;
  if (target !== undefined && !/^[a-z0-9_]+(?:-[a-z0-9_]+){2,4}$/.test(target)) {
    throw new Error("Expected one built-in Rust target triple");
  }
  return target;
}

function releaseDir(root, target) {
  return target ? join(root, target, "release") : join(root, "release");
}

module.exports = { cargoTarget, macTarget, releaseDir };
