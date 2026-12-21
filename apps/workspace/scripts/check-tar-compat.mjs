// Benign round trips through the three tar consumers, with no downloads.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.env.ELECTRON_BUILDER_7ZIP_PATH, "Set ELECTRON_BUILDER_7ZIP_PATH to an installed 7za binary");
const require = createRequire(import.meta.url);
const app = fileURLToPath(new URL("../packages/app", import.meta.url));
const builder = dirname(require.resolve("app-builder-lib/package.json"));
const gyp = dirname(require.resolve("node-gyp/package.json"));
const eas = dirname(require.resolve("eas-cli/package.json", { paths: [app] }));
const tarConsumers = [builder, gyp, eas].map((parent) => createRequire(join(parent, "package.json")));
for (const consumer of tarConsumers) {
  assert.equal(consumer("tar/package.json").version, "8.1.10");
}

const temp = mkdtempSync(join(tmpdir(), "pilsner-tar-compat-"));
const originalTmp = process.env.TMPDIR;
process.env.TMPDIR = temp;
const payload = "disposable tar content\n";
const fixture = join(temp, "Fixture.app");
mkdirSync(fixture);
writeFileSync(join(fixture, "fixture.txt"), payload);

try {
  const builderArchive = join(temp, "builder.tar.gz");
  const out = join(temp, "builder-unpacked");
  mkdirSync(out);
  await require(join(builder, "out/targets/archive.js")).tar({
    compression: "normal",
    format: "tar.gz",
    outFile: builderArchive,
    dirToArchive: fixture,
    isMacApp: false,
    tempDirManager: { getTempFile: async () => join(temp, "builder.tar") },
  });
  await require(join(builder, "out/util/electronGet.js")).extractArchive(builderArchive, out);
  assert.equal(readFileSync(join(out, "fixture.txt"), "utf8"), payload);
  console.log("PASS: app-builder-lib creates and extracts a packaging tarball");

  const { path: easArchive, cleanupAsync } = await require(join(eas, "build/simulator/appArchive.js"))
    .createAppArchiveAsync(fixture, { handleInterrupt: false });
  try {
    const { makeProjectMetadataFileAsync } = require(join(eas, "build/build/utils/repository.js"));
    const metadata = await makeProjectMetadataFileAsync(easArchive);
    assert.deepEqual(JSON.parse(readFileSync(metadata.path, "utf8")).archiveContent, ["Fixture.app/fixture.txt"]);
    const { extractAppFromLocalArchiveAsync } = require(join(eas, "build/utils/download.js"));
    const originalPath = process.env.PATH;
    try {
      const withoutSystemTar = join(temp, "empty-path");
      mkdirSync(withoutSystemTar);
      process.env.PATH = withoutSystemTar;
      const extracted = await extractAppFromLocalArchiveAsync(easArchive, "IOS");
      assert.equal(readFileSync(join(extracted, "fixture.txt"), "utf8"), payload);
    } finally {
      process.env.PATH = originalPath;
    }
  } finally {
    await cleanupAsync();
  }
  console.log("PASS: eas-cli creates, lists and extracts an app archive through its JS fallback");

  const gypScript = join(gyp, "bin/node-gyp.js");
  const nodeRoot = resolve(process.argv[2] ?? join(dirname(process.execPath), ".."));
  const realHeaders = join(nodeRoot, "include/node");
  const target = process.argv[3] ?? process.versions.node;
  const gypTar = tarConsumers[1]("tar");
  const archive = join(temp, "node-headers.tar.gz");
  const headers = join(temp, "headers");
  const devdir = join(temp, "node-gyp");
  const hasHeaders = existsSync(join(realHeaders, "node_api.h"));
  if (hasHeaders) {
    await gypTar.create({ cwd: nodeRoot, prefix: "node-fixture", file: archive, gzip: true }, ["include/node"]);
  } else {
    const fixtureHeaders = join(headers, "node-fixture/include/node");
    mkdirSync(fixtureHeaders, { recursive: true });
    writeFileSync(join(fixtureHeaders, "node_api.h"), payload);
    writeFileSync(join(fixtureHeaders, "ignore.txt"), payload);
    await gypTar.create({ cwd: headers, file: archive, gzip: true }, ["node-fixture"]);
  }
  const runGyp = (...args) => execFileSync(process.execPath, [gypScript, ...args], {
    cwd: temp, stdio: "pipe", timeout: 90_000,
  });
  runGyp("install", `--devdir=${devdir}`, `--target=${target}`, `--tarball=${archive}`);
  const installed = join(devdir, target, "include/node");
  assert.equal(readFileSync(join(installed, "node_api.h"), "utf8"),
    hasHeaders ? readFileSync(join(realHeaders, "node_api.h"), "utf8") : payload);
  assert.ok(!existsSync(join(installed, "ignore.txt")));
  console.log("PASS: node-gyp installs and filters a local header tarball");

  if (hasHeaders) {
    writeFileSync(join(temp, "binding.gyp"), '{"targets":[{"target_name":"fixture","sources":["fixture.c"]}]}\n');
    writeFileSync(join(temp, "fixture.c"), [
      "#include <node_api.h>",
      "static napi_value init(napi_env env, napi_value exports) {",
      '  napi_set_named_property(env, exports, "qualified", exports);',
      "  return exports;",
      "}",
      "NAPI_MODULE(NODE_GYP_MODULE_NAME, init)",
    ].join("\n"));
    runGyp("rebuild", `--target=${target}`, `--nodedir=${join(devdir, target)}`);
    const addon = require(join(temp, "build/Release/fixture.node"));
    assert.equal(addon.qualified, addon);
    console.log("PASS: node-gyp builds and loads a native Node-API addon using the extracted headers");
  }
} finally {
  if (originalTmp === undefined) delete process.env.TMPDIR;
  else process.env.TMPDIR = originalTmp;
  rmSync(temp, { recursive: true, force: true });
}
