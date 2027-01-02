const assert = require("node:assert/strict");
const { existsSync, lstatSync, readdirSync, readFileSync } = require("node:fs");
const { join, resolve } = require("node:path");
const { listPackage, extractFile } = require("../../workspace/node_modules/@electron/asar");

function verifyInstalledModes(bundle) {
  // Framework links point into Versions; inspect those files in place, never through a link.
  function visit(path) {
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) return;
    const required = stat.isDirectory() || (stat.mode & 0o111) ? 0o555 : 0o444;
    assert.equal(stat.mode & required, required, "Unreadable Mac app payload (Apple 90255): " + path);
    if (stat.isDirectory()) {
      for (const entry of readdirSync(path)) visit(join(path, entry));
    }
  }
  assert(lstatSync(bundle).isDirectory(), "Expected a Mac application directory");
  visit(bundle);
}

function verifyStoreResources(resources) {
  const manifest = join(resources, "PrivacyInfo.xcprivacy");
  assert(lstatSync(manifest).isFile(), "Expected the Store app's own privacy manifest");
  assert(readFileSync(manifest).equals(readFileSync(join(__dirname, "PrivacyInfo.xcprivacy"))),
    "Packaged Mac privacy declaration differs from the reviewed source");
  const archive = join(resources, "app.asar");
  assert.deepEqual(listPackage(archive).sort(), [
    "/macos", "/macos/store.cjs", "/package.json", "/renderer.cjs",
  ], "The Store app archive must include only the client entry and renderer loader");
  assert.equal(JSON.parse(extractFile(archive, "package.json")).main, "macos/store.cjs");
  const dist = join(resources, "app-dist");
  assert(existsSync(join(dist, "index.html")), "Packaged workspace HTML missing");
  assert(existsSync(join(dist, "pilsner-engine.wasm")), "Packaged browser engine missing");
  assert(!existsSync(join(resources, "bin")), "The Store app must not ship host binaries");
  assert(!existsSync(join(resources, "app.asar.unpacked")), "The Store app must not ship native addons");
  assert(!existsSync(join(resources, "pilsner-client-engine.node")), "The Store app must use the browser engine");
  for (const entry of readdirSync(dist, { recursive: true, withFileTypes: true })) {
    assert(!entry.isSymbolicLink(), "Store assets must not contain symlinks");
    assert(!/\.(?:map|node|dylib|so|exe)$/i.test(entry.name), "Unexpected Store resource: " + entry.name);
  }
}

if (require.main === module) {
  assert.equal(process.argv.length, 3, "Pass an absolute or relative Pilsner.app path");
  verifyStoreResources(resolve(process.argv[2], "Contents", "Resources"));
  verifyInstalledModes(resolve(process.argv[2]));
  console.log("PASS: Store package contains the isolated workspace renderer and browser engine");
}
module.exports = ({ appOutDir, packager, electronPlatformName }) => {
  const resources = electronPlatformName === "darwin" || electronPlatformName === "mas"
    ? join(appOutDir, packager.appInfo.productFilename + ".app", "Contents", "Resources")
    : join(appOutDir, "resources");
  verifyStoreResources(resources);
  if (electronPlatformName === "darwin" || electronPlatformName === "mas") {
    verifyInstalledModes(resolve(resources, "..", ".."));
  }
};
module.exports.verifyStoreResources = verifyStoreResources;
module.exports.verifyInstalledModes = verifyInstalledModes;
