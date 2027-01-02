const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { accessSync, constants, existsSync, readdirSync, statSync } = require("node:fs");
const { join, resolve } = require("node:path");
const { directBundleId, keychainGroups, readEntitlements, verifiedGroup } = require("../mac-touch-id.cjs");
const { extractFile } = require("../../workspace/node_modules/@electron/asar");
const { verifyDirectTicket } = require("../scripts/direct-notary.cjs");
const { verifyInstalledModes } = require("./verify-store-bundle.cjs");

function* childApps(dir) {
  if (!existsSync(dir)) return;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const path = join(dir, entry.name);
    if (entry.name.endsWith(".app")) yield path;
    yield* childApps(path);
  }
}

function verifyDirectBundle(app, { requireTouchId = false } = {}) {
  verifyInstalledModes(app);
  const contents = join(app, "Contents");
  const resources = join(contents, "Resources");
  const readPlist = key => execFileSync("/usr/libexec/PlistBuddy",
    ["-c", "Print :" + key, join(contents, "Info.plist")], { encoding: "utf8" }).trim();
  assert.equal(readPlist("CFBundleIdentifier"), directBundleId);
  const file = readPlist("CFBundleExecutable");
  assert.match(file, /^[a-zA-Z0-9 ._-]+$/);
  const executable = join(contents, "MacOS", file);
  const helpers = ["pilsner", "pilsner-terminal-worker", "pilsner-automation", "pilsner-mcp"]
    .map(name => join(resources, "bin", name));
  const licensed = ["pilsner-enterprise", "pilsner-managed-host"];
  if (process.env.PILSNER_OFFICIAL_DISTRIBUTION === "1" ||
      licensed.some(name => existsSync(join(resources, "bin", name)))) {
    for (const name of licensed) {
      const path = join(resources, "bin", name);
      helpers.push(path);
      assert(statSync(join(resources, "legal", "enterprise", name + "-LICENSE")).isFile());
      assert.equal(execFileSync(path, ["--version"], { encoding: "utf8" }).trim(),
        name + " " + require("../package.json").version);
    }
    assert(statSync(join(resources, "legal", "enterprise", "RUST-ATTRIBUTION.tsv")).isFile());
  }
  for (const path of [executable, ...helpers]) accessSync(path, constants.X_OK);
  const addon = join(resources, "pilsner-client-engine.node");
  for (const name of ["pilsner-engine.wasm", "index.html"]) {
    assert(statSync(join(resources, "app-dist", name)).isFile(), "Missing workspace asset: " + name);
  }
  const asar = join(resources, "app.asar");
  assert.equal(JSON.parse(extractFile(asar, "package.json")).main, "launch.cjs");
  assert(extractFile(asar, "mac-touch-id.cjs").length, "Missing Touch ID runtime module");
  const arch = process.arch === "arm64" ? "arm64" : "x86_64";
  for (const path of [executable, ...helpers, addon]) {
    assert.equal(execFileSync("lipo", ["-archs", path], { encoding: "utf8" }).trim(), arch, path);
    execFileSync("codesign", ["--verify", "--strict", path]);
  }
  execFileSync("codesign", ["--verify", "--deep", "--strict", app]);
  const groups = readEntitlements(executable)[keychainGroups];
  if (requireTouchId || groups !== undefined) {
    assert(verifiedGroup(executable), "Missing or invalid main-only Touch ID keychain group");
    assert(statSync(join(contents, "embedded.provisionprofile")).isFile(), "Missing Touch ID provisioning profile");
  }
  for (const helper of [...helpers, addon, ...childApps(join(contents, "Frameworks")),
    ...childApps(join(contents, "Library", "LoginItems"))]) {
    assert.equal(readEntitlements(helper)[keychainGroups], undefined, "Helper acquired a keychain group: " + helper);
  }
  console.log("PASS: signed direct bundle, helpers and native engine for " + arch);
}

module.exports = ({ appOutDir, packager }) => {
  const app = join(appOutDir, packager.appInfo.productFilename + ".app");
  verifyDirectBundle(app, {
    requireTouchId: !!packager.platformSpecificBuildOptions.sign,
  });
  verifyDirectTicket(app, packager.platformSpecificBuildOptions);
};

if (require.main === module) {
  const [app, mode, ...extra] = process.argv.slice(2);
  assert(app && extra.length === 0 && (!mode || mode === "--require-touch-id"),
    "Pass a Pilsner.app path [--require-touch-id]");
  verifyDirectBundle(resolve(app), { requireTouchId: mode === "--require-touch-id" });
}
