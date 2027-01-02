import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { loopbackSocket, registryValues, setupArguments, verifySetup } from "./windows_desktop_smoke.mjs";

const runner = fileURLToPath(new URL("./windows_desktop_smoke.mjs", import.meta.url));
const version = "0.2.0-beta.3";
const data = "reviewed test input";
const hash = createHash("sha256").update(data).digest("hex");

test("verification refuses an altered, renamed, or symlinked installer", async t => {
  const root = await mkdtemp(join(tmpdir(), "windows-desktop-test-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const installer = join(root, "Pilsner Setup 0.2.0-beta.3.exe");
  await writeFile(installer, data);
  assert.deepEqual(await verifySetup(installer, hash, version, hash, hash), {
    version, setupSha256: hash, installedAsarSha256: hash, installedCliSha256: hash,
  });
  await assert.rejects(verifySetup(installer, hash, "0.2.0", hash, hash), /filename differs/);
  await assert.rejects(verifySetup(installer, hash, version, "bad"), /app\.asar SHA-256/);
  await assert.rejects(verifySetup(installer, hash, version, hash, "bad"), /pilsner\.exe SHA-256/);
  await writeFile(installer, "replaced");
  await assert.rejects(verifySetup(installer, hash, version, hash, hash), /differs from reviewed/);
  if (process.platform !== "win32") {
    const other = join(root, "Pilsner Setup 0.2.0.exe");
    await symlink(installer, other);
    await assert.rejects(verifySetup(other, hash, "0.2.0", hash, hash), /regular file/);
  }
});

test("verify-only produces no execution claims and never overwrites evidence", async t => {
  const root = await mkdtemp(join(tmpdir(), "windows-desktop-test-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const installer = join(root, "Pilsner Setup 0.2.0-beta.3.exe");
  const evidence = join(root, "evidence.json");
  await writeFile(installer, data);
  const args = [runner, "--candidate", installer, "--candidate-sha256", hash, "--candidate-version",
    version, "--candidate-asar", hash, "--candidate-cli", hash, "--evidence", evidence];
  if (process.platform !== "win32") {
    const attempt = spawnSync(process.execPath, args, { encoding: "utf8" });
    assert.equal(attempt.status, 1);
    assert.match(attempt.stderr, /requires native Windows x64/);
  }
  const result = spawnSync(process.execPath, [...args, "--verify-only"], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  const original = await readFile(evidence, "utf8");
  const report = JSON.parse(original);
  assert.equal(report.mode, "setup-hash-verification");
  for (const check of ["candidateInstall", "rendererAndNativeIpc", "upgrade", "rollback", "candidateUninstall",
    "embeddedPlatformAssertion", "windowsHelloProviderIdentity"]) {
    assert.equal(report[check], "not-run");
  }
  const passkeys = spawnSync(process.execPath, [...args, "--verify-only", "--passkeys"], { encoding: "utf8" });
  assert.equal(passkeys.status, 1);
  assert.match(passkeys.stderr, /requires native interactive execution/);
  const replace = spawnSync(process.execPath, [...args, "--verify-only"], { encoding: "utf8" });
  assert.equal(replace.status, 1);
  assert.equal(await readFile(evidence, "utf8"), original);
});

test("a failed payload check preserves unexecuted checks in the report and exits nonzero", async t => {
  const root = await mkdtemp(join(tmpdir(), "windows-desktop-failure-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const installer = join(root, `Pilsner Setup ${version}.exe`);
  const evidence = join(root, "evidence.json");
  await writeFile(installer, data);
  const result = spawnSync(process.execPath, [runner, "--candidate", installer,
    "--candidate-sha256", hash, "--candidate-version", version, "--candidate-asar", hash,
    "--candidate-cli", hash, "--evidence", evidence, "--scratch", root, "--verify-only",
    "--seven-zip", join(root, "missing-7zip")], { encoding: "utf8" });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /ENOENT/);
  const report = JSON.parse(await readFile(evidence, "utf8"));
  assert.equal(report.status, "failed");
  assert.equal(report.candidate.setupSha256, hash);
  assert.equal(report.candidateInstall, "not-run");
  assert.equal(report.embeddedPlatformAssertion, "not-run");
});

test("an upgrade can reuse the desktop shell but needs a different Rust host", async t => {
  const root = await mkdtemp(join(tmpdir(), "windows-pair-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const args = [runner, "--verify-only", "--evidence", join(root, "paired.json")];
  for (const [name, release] of [["baseline", "0.2.0-beta.2"], ["candidate", version]]) {
    const installer = join(root, `Pilsner Setup ${release}.exe`);
    await writeFile(installer, name);
    const setup = createHash("sha256").update(name).digest("hex");
    args.push("--" + name, installer, "--" + name + "-version", release,
      "--" + name + "-sha256", setup, "--" + name + "-asar", hash, "--" + name + "-cli", hash);
  }
  const same = spawnSync(process.execPath, args, { encoding: "utf8" });
  assert.equal(same.status, 1);
  assert.match(same.stderr, /CLIs are identical/);
  args[args.length - 1] = createHash("sha256").update("new CLI").digest("hex");
  const changed = spawnSync(process.execPath, args, { encoding: "utf8" });
  assert.equal(changed.status, 0, changed.stderr);
  assert.equal(JSON.parse(changed.stdout).upgrade, "not-run");
});

test("uses a local NSIS path with spaces and rejects path injection", () => {
  assert.deepEqual(setupArguments("D:\\Smoke Fixture\\Installed Pilsner"), [
    "/S", "/currentuser", "/D=D:\\Smoke Fixture\\Installed Pilsner",
  ]);
  for (const path of ['relative', '\\\\server\\fixture', 'C:\\bad"path', "C:\\bad\npath"]) {
    assert.throws(() => setupArguments(path), /absolute local drive path/);
  }
  const registry = registryValues('HKEY_CURRENT_USER\\Software\\fixture\r\n' +
    '    DisplayVersion    REG_SZ    0.2.0-beta.3\r\n' +
    '    QuietUninstallString    REG_SZ    "D:\\Smoke Fixture\\Uninstall Pilsner.exe" /currentuser /S\r\n');
  assert.equal(registry.DisplayVersion, version);
  assert.equal(registry.QuietUninstallString, '"D:\\Smoke Fixture\\Uninstall Pilsner.exe" /currentuser /S');
});

test("rejects a DevTools endpoint outside the fixture loopback", () => {
  assert.equal(loopbackSocket("ws://127.0.0.1:41234/devtools/page/ABC123"),
    "ws://127.0.0.1:41234/devtools/page/ABC123");
  for (const address of [
    "ws://192.0.2.1:41234/devtools/page/ABC123",
    "ws://127.0.0.1/devtools/page/ABC123",
    "http://127.0.0.1:41234/devtools/page/ABC123",
    "ws://user@127.0.0.1:41234/devtools/page/ABC123",
    "ws://127.0.0.1:41234/arbitrary",
  ]) assert.throws(() => loopbackSocket(address));
});
