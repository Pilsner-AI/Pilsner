const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { chmod, copyFile, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { dirname, join } = require("node:path");
const { test } = require("node:test");
const { default: afterPack, helper, supportsDebugWorker } = require("./package-debug-worker.cjs");
const { executable } = require("../native-entry.cjs");

async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), "pilsner-desktop-worker-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const projectDir = join(root, "project");
  const appOutDir = join(root, "unpacked");
  const resources = join(appOutDir, "resources");
  const source = join(projectDir, "resources", "bin", helper);
  const host = executable({ packaged: true, resources, platform: "linux" });
  await mkdir(dirname(source), { recursive: true });
  return {
    context: { appOutDir, electronPlatformName: "linux", arch: 1, packager: { projectDir } },
    source,
    destination: join(dirname(host), helper),
  };
}

test("Linux x64 requires a real helper; other packages never look for it", async t => {
  const { context, source, destination } = await fixture(t);
  assert.equal(supportsDebugWorker("x86_64-unknown-linux-gnu"), true);
  for (const [electronPlatformName, arch, target] of [
    ["linux", 3, "aarch64-unknown-linux-gnu"],
    ["win32", 1, "x86_64-pc-windows-msvc"],
    ["darwin", 1, "x86_64-apple-darwin"],
  ]) {
    assert.equal(supportsDebugWorker(target), false);
    await afterPack({ ...context, electronPlatformName, arch });
    await assert.rejects(stat(destination), { code: "ENOENT" });
  }
  await assert.rejects(afterPack(context), /requires the native debug worker/);
  await writeFile(source, "not an executable");
  await assert.rejects(afterPack(context), /regular executable/);
  await chmod(source, 0o755);
  await assert.rejects(afterPack(context), /x86-64 ELF executable/);
  if (process.platform !== "win32") {
    await rm(source);
    await symlink(process.execPath, source);
    await assert.rejects(afterPack(context), /regular executable/);
  }
  await assert.rejects(stat(destination), { code: "ENOENT" });
});

const candidate = process.env.PILSNER_TEST_DEBUG_WORKER;
test("packages the Rust helper next to the installed host with an executable version probe", {
  skip: !candidate && "set PILSNER_TEST_DEBUG_WORKER to the built Rust helper",
}, async t => {
  const { context, source, destination } = await fixture(t);
  await copyFile(candidate, source);
  await afterPack(context);
  assert.ok((await stat(destination)).mode & 0o111);
  assert.deepEqual(await readFile(destination), await readFile(candidate));
  const run = (...args) => execFileSync(destination, args, {
    timeout: 5000, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"],
  });
  assert.match(run("--version"), /^pilsner-debug-worker \d+\.\d+\.\d+[^\n]*\n$/);
  assert.equal(run("-V"), run("--version"));
  assert.throws(() => run("--version", "extra"), /usage: pilsner-debug-worker/);
});
