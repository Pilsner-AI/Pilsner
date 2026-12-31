const assert = require("node:assert/strict");
const { test } = require("node:test");
const { join } = require("node:path");
const { cargoTarget, macTarget, releaseDir } = require("./cargo-target.cjs");

test("explicit Mac Electron architecture wins over configured Cargo target", () => {
  const target = cargoTarget(["--target", macTarget("arm64")], "x86_64-unknown-linux-gnu");
  assert.equal(releaseDir("/build/target", target), join("/build/target", "aarch64-apple-darwin", "release"));
  assert.equal(macTarget("x64"), "x86_64-apple-darwin");
  assert.throws(() => macTarget("ia32"));
});

test("configured targets use Cargo's target-specific output directory", () => {
  assert.equal(releaseDir("/build", cargoTarget([], "x86_64-pc-windows-msvc")),
    join("/build", "x86_64-pc-windows-msvc", "release"));
  assert.equal(releaseDir("/build", cargoTarget([])), join("/build", "release"));
  assert.throws(() => cargoTarget(["--target", "../target"]));
});
