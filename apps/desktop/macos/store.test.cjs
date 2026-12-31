const assert = require("node:assert/strict");
const { test } = require("node:test");
const fs = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { verifyInstalledModes } = require("./verify-store-bundle.cjs");
const { prepareEmbeddedProfile } = require("./verify-signed-store.cjs");
const { allowedPermission, externalLink, policy } = require("./store.cjs");
const config = require("./electron-builder.store.json");
const direct = require("../package.json");

test("Store shell exposes only its own sanitized clipboard writes and HTTPS links", () => {
  assert.equal(allowedPermission("clipboard-sanitized-write", "pilsner-app://workspace/"), true);
  assert.equal(allowedPermission("clipboard-read", "pilsner-app://workspace/"), false);
  assert.equal(allowedPermission("media", "pilsner-app://workspace/"), false);
  assert.equal(allowedPermission("clipboard-sanitized-write", "https://workspace/"), false);
  assert.equal(externalLink("https://pilsner.app/docs"), "https://pilsner.app/docs");
  for (const invalid of ["file:///tmp/test", "ssh://some-host", "http://some-host", "https://u@pilsner.app/"]) {
    assert.equal(externalLink(invalid), null);
  }
  assert(policy.includes("default-src 'none'"));
  assert(!policy.includes("'unsafe-eval'"));
});

test("Store and direct builds have separate entry points and packaging inputs", () => {
  assert.notEqual(config.extraMetadata.main, direct.main);
  assert.deepEqual(config.files, ["macos/store.cjs", "renderer.cjs"]);
  assert.deepEqual(config.extraResources.map(entry => entry.to), ["app-dist"]);
  assert.equal(config.publish, null);
});

function bundleFixture(t) {
  const root = fs.mkdtempSync(join(tmpdir(), "pilsner-mac-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const bundle = join(root, "Pilsner.app");
  const contents = join(bundle, "Contents");
  fs.mkdirSync(contents, { recursive: true });
  for (const dir of [bundle, contents]) fs.chmodSync(dir, 0o755);
  return { root, bundle, contents };
}

test("a root-installed Mac app must be traversable, readable and executable for other users", { skip: process.platform === "win32" }, t => {
  const { bundle, contents } = bundleFixture(t);
  const entry = join(contents, "Pilsner");
  fs.writeFileSync(entry, "payload");
  fs.symlinkSync(".", join(contents, "Current"));
  for (const mode of [0o600, 0o640, 0o700, 0o744, 0o754]) {
    fs.chmodSync(entry, mode);
    assert.throws(() => verifyInstalledModes(bundle), /90255/);
  }
  for (const mode of [0o444, 0o644, 0o555, 0o755]) {
    fs.chmodSync(entry, mode);
    verifyInstalledModes(bundle);
  }
  fs.chmodSync(contents, 0o744);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
  fs.chmodSync(contents, 0o755);
  fs.chmodSync(bundle, 0o700);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
});

test("signing makes only the embedded profile readable, never a linked input", { skip: process.platform === "win32" }, t => {
  const { root, bundle, contents } = bundleFixture(t);
  const original = join(root, "source.provisionprofile");
  const copy = join(contents, "embedded.provisionprofile");
  fs.writeFileSync(original, "profile", { mode: 0o600 });
  for (const link of [fs.symlinkSync, fs.linkSync]) {
    link(original, copy);
    assert.throws(() => prepareEmbeddedProfile(bundle));
    fs.unlinkSync(copy);
  }
  fs.copyFileSync(original, copy);
  assert.throws(() => verifyInstalledModes(bundle), /90255/);
  prepareEmbeddedProfile(bundle);
  verifyInstalledModes(bundle);
  assert.equal(fs.statSync(original).mode & 0o777, 0o600);
  assert.equal(fs.statSync(copy).mode & 0o777, 0o644);
  assert.deepEqual(fs.readFileSync(copy), fs.readFileSync(original));
});
