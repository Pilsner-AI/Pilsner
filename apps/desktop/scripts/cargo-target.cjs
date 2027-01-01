const { existsSync } = require("node:fs");
const { homedir } = require("node:os");
const { join, resolve } = require("node:path");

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

function releaseEnvironment(root, input = process.env) {
  if (!existsSync(join(root, "scripts", "desktop_licensed_runtime.py")) &&
      input.PILSNER_OFFICIAL_DISTRIBUTION !== "1") return input;
  const env = { ...input };
  // Cargo evaluates later mappings first. Generated files need a more
  // specific rule than the checkout or the enclosing build volume.
  const mappings = [
    [resolve(input.CARGO_HOME || join(homedir(), ".cargo")), "/build/cargo"],
    [resolve(root), "/source"],
    [resolve(root, input.CARGO_TARGET_DIR || "target"), "/build/target"],
  ];
  const flags = input.CARGO_ENCODED_RUSTFLAGS !== undefined
    ? input.CARGO_ENCODED_RUSTFLAGS.split("\x1f").filter(Boolean)
    : (input.RUSTFLAGS || "").split(/\s+/).filter(Boolean);
  env.CARGO_ENCODED_RUSTFLAGS = [
    ...flags, ...mappings.map(([from, to]) => "--remap-path-prefix=" + from + "=" + to),
  ].join("\x1f");
  if (process.platform !== "win32") {
    const native = mappings.filter(([from]) => !/\s/.test(from))
      .map(([from, to]) => "-ffile-prefix-map=" + from + "=" + to);
    for (const variable of ["CFLAGS", "CXXFLAGS"]) {
      env[variable] = [input[variable], ...native].filter(Boolean).join(" ");
    }
  }
  return env;
}

module.exports = { cargoTarget, macTarget, releaseDir, releaseEnvironment };
