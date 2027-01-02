#!/usr/bin/env node
// Exercise the standard per-user NSIS package in a disposable, offline Windows x64 guest.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import { copyFile, lstat, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { release, tmpdir } from "node:os";
import { basename, dirname, join, resolve, win32 } from "node:path";
import { fileURLToPath } from "node:url";
import { Transform, Writable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { setTimeout as pause } from "node:timers/promises";
import { parseArgs } from "node:util";
import { startPasskeyFixture } from "./windows_passkey_fixture.mjs";

const timeout = 90_000;
const guid = "2677b91c-92a4-5260-8896-b98e54dca841"; // Electron Builder UUIDv5 for app.pilsner.desktop.
const registryKey = `Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${guid}`;
const installKey = `Software\\${guid}`;
const uninstallerName = "Uninstall Pilsner.exe";
const sha = /^[0-9a-f]{64}$/;
const versionPattern = /^[0-9]+\.[0-9]+\.[0-9]+(?:-beta\.[0-9]+)?$/;
const providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"];

async function digest(path) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest("hex");
}

async function exists(path) {
  try { await lstat(path); return true; }
  catch (error) { if (error.code === "ENOENT") return false; throw error; }
}

export async function verifySetup(path, expectedSha, version, installedAsarSha, installedCliSha) {
  assert.match(expectedSha, sha, "Expected reviewed Setup SHA-256");
  assert.match(installedAsarSha, sha, "Expected reviewed app.asar SHA-256");
  assert.match(installedCliSha, sha, "Expected reviewed pilsner.exe SHA-256");
  assert.match(version, versionPattern, "Expected Pilsner version");
  assert.equal(basename(path), `Pilsner Setup ${version}.exe`, "Setup filename differs from version");
  assert.ok((await lstat(path)).isFile(), "Setup must be a regular file");
  assert.equal(await digest(path), expectedSha, "Setup SHA-256 differs from reviewed input");
  return { version, setupSha256: expectedSha, installedAsarSha256: installedAsarSha, installedCliSha256: installedCliSha };
}

// Extract one named member to stdout so archive paths are never written to disk.
async function extractMember(sevenZip, format, archive, member, output, maxSize) {
  const child = spawn(sevenZip, ["x", "-so", "-spd", "-ssc", "-t" + format, "--", archive, member], {
    stdio: ["ignore", "pipe", "pipe"], windowsHide: true, timeout,
  });
  let errors = "";
  child.stderr.setEncoding("utf8").on("data", chunk => { errors = (errors + chunk).slice(-4000); });
  const finished = new Promise((accept, reject) => {
    child.once("error", reject);
    child.once("close", (code, signal) => code === 0 ? accept() :
      reject(new Error(`Cannot extract ${member} (7-Zip: ${code ?? signal}): ${errors.trim()}`)));
  });
  let size = 0;
  const limit = new Transform({
    transform(chunk, _encoding, callback) {
      size += chunk.length;
      callback(size > maxSize ? new Error(`Archive member too large: ${member}`) : null, chunk);
    },
  });
  try {
    await Promise.all([finished, pipeline(child.stdout, limit, output)]);
    assert(size > 0, `Archive member missing or empty: ${member}`);
  } finally {
    if (child.exitCode == null && child.signalCode == null) child.kill();
    // Release the staged archive before removing it, including on Windows.
    await finished.catch(() => {});
  }
}

async function verifyEmbeddedPayload(sevenZip, setup, meta, scratch) {
  const directory = await mkdtemp(join(scratch, "pilsner-setup-payload-"));
  try {
    const staged = join(directory, basename(setup));
    const nested = join(directory, "app-64.7z");
    await copyFile(setup, staged);
    assert.equal(await digest(staged), meta.setupSha256, "Staged Setup hash mismatch");
    await extractMember(sevenZip, "NSIS", staged, "$PLUGINSDIR/app-64.7z",
      createWriteStream(nested, { flags: "wx", mode: 0o600 }), 1024 ** 3);
    for (const [member, expected] of [
      ["resources/app.asar", meta.installedAsarSha256],
      ["resources/bin/pilsner.exe", meta.installedCliSha256],
    ]) {
      const hash = createHash("sha256");
      await extractMember(sevenZip, "7z", nested, member, new Writable({
        write(chunk, _encoding, callback) { hash.update(chunk); callback(); },
      }), 256 * 1024 ** 2);
      assert.equal(hash.digest("hex"), expected, `Embedded ${member} SHA-256 differs from reviewed input`);
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

export function setupArguments(directory) {
  assert.match(directory, /^[A-Z]:\\[^"\r\n]+$/i, "NSIS requires an absolute local drive path");
  // NSIS treats everything after /D= as the directory, including spaces.
  return ["/S", "/currentuser", `/D=${directory}`];
}

export function registryValues(stdout) {
  return Object.fromEntries(stdout.split(/\r?\n/).flatMap(line => {
    const match = /^\s+(\S+)\s+REG_\w+\s+(.*?)\s*$/.exec(line);
    return match ? [[match[1], match[2]]] : [];
  }));
}

const samePath = (left, right) => win32.normalize(left).toLowerCase() === win32.normalize(right).toLowerCase();

function command(path, args, options) {
  const proc = spawnSync(path, args, { ...options, windowsHide: true, encoding: "utf8", timeout });
  if (proc.error) throw proc.error;
  return proc;
}

function success(path, args, options) {
  const result = command(path, args, options);
  assert.equal(result.status, 0, `${basename(path)} ${args.join(" ")} failed: ${result.stderr?.trim()}`);
  return result.stdout;
}

function registry(system, hive, view, key = registryKey, allowMissing = true) {
  const args = ["query", `${hive}\\${key}`, `/reg:${view}`];
  const result = command(join(system, "reg.exe"), args);
  if (result.status === 1 && allowMissing) {
    // Check that the same hive and view are actually readable before treating exit 1 as absent.
    registry(system, hive, view, win32.dirname(key), false);
    return null;
  }
  assert.equal(result.status, 0, `Cannot inspect ${hive} registry (${view}-bit): ${result.stderr?.trim()}`);
  return registryValues(result.stdout);
}

async function eventually(label, action) {
  const deadline = Date.now() + timeout;
  let lastError;
  while (Date.now() < deadline) {
    try { const value = await action(); if (value) return value; }
    catch (error) { lastError = error; }
    await pause(200);
  }
  throw new Error(`Timed out waiting for ${label}`, { cause: lastError });
}

export function loopbackSocket(value) {
  const url = new URL(value);
  assert.equal(url.protocol, "ws:");
  assert.equal(url.hostname, "127.0.0.1");
  assert.ok(url.port && !url.username && !url.password && !url.search && !url.hash);
  assert.match(url.pathname, /^\/devtools\/(page|browser)\/[a-z0-9-]+$/i);
  return url.href;
}

function cdp(value) {
  const socket = new WebSocket(loopbackSocket(value));
  let next = 0;
  return new Promise((accept, reject) => {
    const deadline = setTimeout(() => { socket.close(); reject(new Error("CDP connection timed out")); }, 5_000);
    socket.addEventListener("error", () => { clearTimeout(deadline); reject(new Error("CDP connection failed")); });
    socket.addEventListener("open", () => {
      clearTimeout(deadline);
      accept({
        close: () => socket.close(),
        send(method, params) {
          const id = ++next;
          return new Promise((resolve, reject) => {
            function complete(error, data) {
              clearTimeout(timer);
              socket.removeEventListener("message", receive);
              socket.removeEventListener("close", closed);
              if (error) reject(error); else resolve(data);
            }
            function receive(event) {
              const reply = JSON.parse(event.data);
              if (reply.id === id) complete(reply.error && new Error(reply.error.message), reply.result);
            }
            function closed() { complete(new Error("Electron closed the CDP connection")); }
            const timer = setTimeout(() => complete(new Error(`CDP ${method} timed out`)), 5_000);
            socket.addEventListener("message", receive);
            socket.addEventListener("close", closed);
            try { socket.send(JSON.stringify({ id, method, params })); }
            catch (error) { complete(error); }
          });
        },
      });
    });
  });
}

// This function runs in the installed sandboxed renderer, not in the Node runner.
async function rendererProbe() {
  const body = document.querySelector("#root");
  const engine = window.pilsnerNativeProjection;
  const local = window.pilsnerLocalHost;
  if (!body?.childElementCount || !body.getBoundingClientRect().height || !engine || !local) return null;
  const page = ["A", "B"].map((text, i) => ({
    seqStart: i + 1, seqEnd: i + 1, provider: "codex", collapsed: [],
    sourceSeqRanges: [{ startSeq: i + 1, endSeq: i + 1 }],
    item: { type: "assistant_message", text },
  }));
  return {
    // Metro supplies browser shims; neither should expose Node.
    nodeExposed: Boolean(window.process?.versions?.node || window.require?.resolve?.paths),
    listen: local.current(),
    serverId: local.serverId(),
    status: await window.paseoDesktop.invoke("cli_daemon_status"),
    projection: engine.version,
    text: JSON.parse(await engine.timeline(JSON.stringify(page)))[0].item.text,
    released: JSON.parse(engine.workspace(JSON.stringify({ kind: "release", id: 17 }))),
  };
}

async function evaluate(devtools, expression) {
  const result = await devtools.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description ?? "Renderer probe threw");
  return result.result.value;
}

function childProcess(binary, args, env, cwd) {
  const child = spawn(binary, args, { env, cwd, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
  let log = "";
  for (const stream of [child.stdout, child.stderr]) {
    stream.on("data", chunk => { log = (log + chunk).slice(-32_768); });
  }
  const done = new Promise(resolve => {
    child.once("error", error => resolve({ error }));
    child.once("exit", (code, signal) => resolve({ code, signal }));
  });
  return { child, done, log: () => log };
}

async function waitForExit(done, ms) {
  const timer = new AbortController();
  try {
    return await Promise.race([done, pause(ms, undefined, { signal: timer.signal })]);
  } finally {
    timer.abort();
  }
}

async function nativeJourney({ root, system, candidate, baseline, inputs, report, passkeys }) {
  const installDir = join(root, "Installed Pilsner");
  const home = join(root, "Product State");
  const restored = join(root, "Recovered State");
  const project = join(root, "Fixture Workspace");
  const roaming = join(root, "Roaming");
  const local = join(root, "Local");
  const temp = join(root, "Temporary");
  const binary = join(installDir, "resources", "bin", "pilsner.exe");
  const launcher = join(installDir, "Pilsner.exe");
  const uninstaller = join(installDir, uninstallerName);
  const endpoint = dir => join(dir, "runtime", "endpoint.json");
  const env = {
    SYSTEMROOT: process.env.SystemRoot, WINDIR: process.env.SystemRoot, PATH: system,
    COMSPEC: join(system, "cmd.exe"), HOME: root, USERPROFILE: root,
    APPDATA: roaming, LOCALAPPDATA: local, TEMP: temp, TMP: temp,
    TOKIO_WORKER_THREADS: "2", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "NUL",
  };
  const config = JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(providers.map(name => [name, { disabled: true, probe: false }])),
  });
  for (const path of [roaming, local, temp, project, home, restored]) await mkdir(path);
  for (const path of [home, restored]) await writeFile(join(path, "config.json"), config, { flag: "wx" });

  const cli = (dir, ...args) =>
    JSON.parse(success(binary, ["--home", dir, "--json", ...args], { env, cwd: root }));
  const installEntry = () => registry(system, "HKCU", 64);
  function checkAbsent() {
    for (const hive of ["HKCU", "HKLM"]) for (const view of [32, 64]) {
      for (const key of [registryKey, installKey]) {
        assert.equal(registry(system, hive, view, key), null, `Existing Pilsner registration in ${hive} (${view}-bit)`);
      }
    }
  }
  function checkEntry(meta) {
    const entry = installEntry();
    assert.equal(entry?.DisplayName, `Pilsner ${meta.version}`, "Missing per-user Pilsner uninstall registration");
    assert.equal(entry.DisplayVersion, meta.version);
    const location = registry(system, "HKCU", 64, installKey)?.InstallLocation;
    assert.ok(location && samePath(location, installDir), "Unexpected registered install directory");
    const path = /^"([^"]+)" \/currentuser \/S$/i.exec(entry.QuietUninstallString)?.[1];
    assert.ok(path && samePath(path, uninstaller), "Unexpected registered uninstaller path or scope");
  }
  async function install(meta, file, replacing) {
    if (replacing) checkEntry(replacing);
    else {
      checkAbsent();
      assert.ok(!(await exists(installDir)), "Unexpected install directory");
    }
    success(file, setupArguments(installDir), {
      env, cwd: root, argv0: `"${file}"`, windowsVerbatimArguments: true,
    });
    checkEntry(meta);
    assert.equal(await digest(join(installDir, "resources", "app.asar")), meta.installedAsarSha256);
    assert.equal(await digest(binary), meta.installedCliSha256, "Installed CLI differs from the reviewed package");
    const helpers = ["pilsner", "pilsner-terminal-worker", "pilsner-mcp", "pilsner-automation"];
    const licensed = ["pilsner-enterprise", "pilsner-managed-host"];
    if (meta === candidate || await exists(join(dirname(binary), "pilsner-enterprise.exe"))) {
      helpers.push(...licensed);
      for (const name of licensed) {
        assert.ok((await lstat(join(installDir, "resources", "legal", "enterprise", name + "-LICENSE"))).isFile());
      }
    }
    for (const name of helpers) {
      const path = join(dirname(binary), name + ".exe");
      assert.equal(success(path, ["--version"], { env, cwd: root }).trim(), `${name} ${meta.version}`);
    }
  }
  async function uninstall(meta) {
    checkEntry(meta);
    success(uninstaller, ["/currentuser", "/S"], { env, cwd: root });
    // NSIS may run the actual uninstall from a temporary copy.
    await eventually("NSIS to remove its registration and install directory", async () =>
      !(await exists(installDir)) && !installEntry() && !registry(system, "HKCU", 64, installKey));
    checkAbsent();
  }
  let passkeyError;
  async function launch(dir, expectedWorkspace, checkPasskeys = false) {
    assert.ok(!(await exists(endpoint(dir))), "Found a pre-existing fixture daemon");
    const suffix = join("Pilsner", "profiles", createHash("sha256").update(dir).digest("hex"));
    const profile = join(roaming, suffix);
    // Electron may resolve appData via a Windows known folder instead of APPDATA.
    const portFiles = [...new Set([profile, join(process.env.APPDATA, suffix)])]
      .map(path => join(path, "DevToolsActivePort"));
    for (const file of portFiles) assert.ok(!(await exists(file)), "Found a pre-existing DevTools port file");
    const { child, done, log } = childProcess(launcher, [
      "--remote-debugging-port=0", "--remote-debugging-address=127.0.0.1", `--user-data-dir=${profile}`,
    ], { ...env, PILSNER_HOME: dir }, root);
    let devtools;
    let started;
    try {
      const address = await eventually("installed Electron to expose loopback DevTools", async () => {
        assert.equal(child.exitCode, null, log());
        const fromLog = /DevTools listening on (ws:\/\/127\.0\.0\.1:\d+\/devtools\/browser\/\S+)/.exec(log())?.[1];
        if (fromLog) return loopbackSocket(fromLog);
        for (const file of portFiles) {
          if (!(await exists(file))) continue;
          const [port, path] = (await readFile(file, "utf8")).trim().split(/\r?\n/);
          return loopbackSocket(`ws://127.0.0.1:${port}${path}`);
        }
      });
      const url = new URL("/json/list", address.replace(/^ws:/, "http:"));
      const target = await eventually("the bundled renderer", async () => {
        const response = await fetch(url, { signal: AbortSignal.timeout(3_000), redirect: "error" });
        assert.ok(response.ok);
        return (await response.json()).find(item => item.type === "page" &&
          /^pilsner-app:\/\/workspace\//.test(item.url));
      });
      assert.equal(new URL(target.webSocketDebuggerUrl).host, url.host);
      devtools = await cdp(target.webSocketDebuggerUrl);
      const probe = await eventually("the renderer's native projection and local IPC", () =>
        evaluate(devtools, `(${rendererProbe})()`));
      started = JSON.parse(await readFile(endpoint(dir), "utf8"));
      assert.match(started.listen, /^127\.0\.0\.1:[1-9]\d*$/);
      assert.deepEqual(probe, {
        nodeExposed: false, listen: started.listen, serverId: started.serverId,
        status: success(binary, ["--home", dir, "daemon", "status"], { env, cwd: root }).trimEnd(),
        projection: 1, text: "AB", released: true,
      });
      assert.equal(cli(dir, "daemon", "status").pid, started.pid);
      const workspace = cli(dir, "--key", "windows-desktop-fixture", "workspace", "create", project);
      assert.ok(workspace.id, "Workspace receipt missing");
      if (expectedWorkspace) assert.deepEqual(workspace, expectedWorkspace);
      const schema = cli(dir, "daemon", "diagnostics").storage.schemaVersion;
      assert.ok(Number.isSafeInteger(schema) && schema > 0, "Running storage schema missing");
      if (checkPasskeys) {
        const fixture = await startPasskeyFixture();
        try {
          console.log("In the installed Pilsner app, open the fixture workspace and a locally routed Browser tab.");
          console.log(`Go to ${fixture.origin}/ in that tab, then create and use the disposable passkey.`);
          console.log("Use the Windows platform authenticator, not a personal account, external browser, or virtual authenticator.");
          await fixture.wait();
          await eventually("the verified passkey result inside the installed Browser tab", () =>
            evaluate(devtools, `(async () => {
              const view = Array.from(document.querySelectorAll("webview")).find(
                item => item.getURL?.() === ${JSON.stringify(fixture.origin + "/")});
              return view?.executeJavaScript('document.querySelector("#status")?.textContent.startsWith("Verified.")');
            })()`));
          report.embeddedPlatformAssertion = "passed";
        } catch (error) {
          report.embeddedPlatformAssertion = "failed";
          passkeyError = error;
        } finally {
          await fixture.close();
        }
      }
      await evaluate(devtools, "setTimeout(() => window.paseoDesktop.window.getCurrentWindow().close(), 100); true");
      assert.deepEqual(await waitForExit(done, 20_000), { code: 0, signal: null }, "Electron did not close cleanly");
      for (const file of portFiles) await rm(file, { force: true });
      cli(dir, "daemon", "stop");
      await eventually("daemon to clear its endpoint", async () => !(await exists(endpoint(dir))));
      return { schema, serverId: started.serverId, workspace };
    } catch (error) {
      if (log()) await writeFile(join(root, `electron-${child.pid ?? "failed"}.log`), log());
      throw error;
    } finally {
      devtools?.close();
      if (child.exitCode === null && child.signalCode === null) {
        child.kill();
        await waitForExit(done, 5_000);
      }
      if (await exists(endpoint(dir))) cli(dir, "daemon", "stop");
    }
  }

  checkAbsent();
  const active = success(join(system, "tasklist.exe"), ["/FO", "CSV", "/NH"]);
  assert.doesNotMatch(active, /^"Pilsner(?:-(?:terminal-worker|automation|mcp))?\.exe",/im,
    "Found a Pilsner process outside the test fixture");
  if (baseline) {
    await install(baseline, inputs.baseline);
    const before = await launch(home);
    report.baselineInstall = "passed";
    await install(candidate, inputs.candidate, baseline);
    const after = await launch(home, before.workspace, passkeys);
    assert.equal(after.serverId, before.serverId);
    assert.ok(after.schema > before.schema, "Baseline must have an older storage schema");
    report.upgrade = { fromSchema: before.schema, toSchema: after.schema };
    const backups = join(home, "backups");
    const matching = (await readdir(backups)).filter(name =>
      name.startsWith(`before-v${before.schema}-to-v${after.schema}-`) && name.endsWith(".db"));
    assert.equal(matching.length, 1, "Expected one automatic pre-migration backup");
    await uninstall(candidate);
    report.candidateUninstall = "passed";
    await install(baseline, inputs.baseline);
    assert.equal(cli(restored, "daemon", "restore", join(backups, matching[0])).serverId, before.serverId);
    assert.deepEqual(await launch(restored, before.workspace), before);
    report.rollback = { restoredSchema: before.schema };
    await uninstall(baseline);
    report.baselineUninstall = "passed";
  } else {
    await install(candidate, inputs.candidate);
    await launch(home, undefined, passkeys);
    await uninstall(candidate);
    report.candidateUninstall = "passed";
  }
  assert.ok(await exists(join(home, "data", "pilsner.db")), "Uninstall removed fixture daemon data");
  report.candidateInstall = "passed";
  report.rendererAndNativeIpc = "passed";
  if (passkeyError) throw passkeyError;
}

const optionNames = [
  "candidate", "candidate-sha256", "candidate-version", "candidate-asar", "candidate-cli",
  "baseline", "baseline-sha256", "baseline-version", "baseline-asar", "baseline-cli", "scratch", "evidence", "seven-zip",
];
async function main() {
  const { values } = parseArgs({
    options: {
      ...Object.fromEntries(optionNames.map(name => [name, { type: "string" }])),
      "verify-only": { type: "boolean" }, "disposable-guest": { type: "boolean" },
      passkeys: { type: "boolean" },
    },
  });
  const verifyOnly = values["verify-only"];
  const sevenZip = values["seven-zip"];
  assert(!sevenZip || verifyOnly, "--seven-zip requires --verify-only");
  assert(!values.passkeys || !verifyOnly, "--passkeys requires native interactive execution");
  if (!verifyOnly) {
    assert.ok(process.platform === "win32" && process.arch === "x64" &&
      process.env.PROCESSOR_ARCHITECTURE?.toUpperCase() === "AMD64" &&
      !process.env.PROCESSOR_ARCHITEW6432, "Execution requires native Windows x64 and x64 Node.js");
    assert.ok(values["disposable-guest"], "Run only in a clean offline guest under a disposable Windows account");
    assert.ok(values.scratch && process.env.SystemRoot && process.env.APPDATA,
      "Native execution requires --scratch, SystemRoot and APPDATA");
  }
  assert.ok(values.evidence, "Supply a new --evidence path");
  assert.ok(!(await exists(values.evidence)), "Evidence already exists");
  async function artifact(name) {
    const options = [name, name + "-sha256", name + "-version", name + "-asar", name + "-cli"].map(key => values[key]);
    if (name === "baseline" && options.every(value => !value)) return null;
    assert.ok(options.every(Boolean), `Supply --${name}, --${name}-sha256, --${name}-version, --${name}-asar and --${name}-cli`);
    return verifySetup(resolve(options[0]), ...options.slice(1));
  }
  const candidate = await artifact("candidate");
  const baseline = await artifact("baseline");
  if (baseline) {
    assert.notEqual(baseline.setupSha256, candidate.setupSha256, "Baseline and candidate are the same Setup");
    // The database lives in the Rust host. Its executable is packaged outside app.asar.
    assert.notEqual(baseline.installedCliSha256, candidate.installedCliSha256, "Baseline and candidate CLIs are identical");
  }
  const report = {
    mode: sevenZip ? "setup-payload-verification" : verifyOnly ? "setup-hash-verification" : "native-windows-x64",
    candidatePayload: "not-run", baselinePayload: "not-run",
    candidate, baseline, authenticode: "not-run", interactiveSetup: "not-run", automaticUpdates: "not-run",
    candidateInstall: "not-run", rendererAndNativeIpc: "not-run", candidateUninstall: "not-run",
    embeddedPlatformAssertion: "not-run", windowsHelloProviderIdentity: "not-run",
    baselineInstall: "not-run", upgrade: "not-run", rollback: "not-run", baselineUninstall: "not-run",
  };
  let failure;
  try {
    if (sevenZip) {
      const scratch = await realpath(values.scratch ?? tmpdir());
      for (const [name, meta] of [["candidate", candidate], ["baseline", baseline]]) {
        if (!meta) continue;
        await verifyEmbeddedPayload(resolve(sevenZip), resolve(values[name]), meta, scratch);
        report[name + "Payload"] = "passed";
      }
    }
    if (!verifyOnly) {
      const system = join(process.env.SystemRoot, "System32");
      const powershell = join(system, "WindowsPowerShell", "v1.0", "powershell.exe");
      const architecture = success(powershell, ["-NoProfile", "-NonInteractive", "-Command",
        "(Get-CimInstance Win32_Processor -ErrorAction Stop).Architecture"], {}).trim().split(/\s+/);
      assert.ok(architecture.every(value => value === "9"), "Host processor is not native Windows x64");
      const scratch = await realpath(values.scratch);
      setupArguments(scratch);
      const root = await mkdtemp(join(scratch, "pilsner-desktop-"));
      report.fixture = root;
      report.windowsRelease = release();
      report.node = process.version;
      const inputs = {};
      try {
        for (const [name, meta] of [["candidate", candidate], ["baseline", baseline]]) {
          if (!meta) continue;
          const directory = join(root, name);
          await mkdir(directory);
          inputs[name] = join(directory, basename(values[name]));
          await copyFile(values[name], inputs[name]);
          assert.equal(await digest(inputs[name]), meta.setupSha256, "Staged Setup hash mismatch");
        }
        await nativeJourney({ root, system, candidate, baseline, inputs, report, passkeys: values.passkeys });
      } catch (error) {
        error.message += ` (fixture retained at ${root})`;
        throw error;
      }
    }
  } catch (error) {
    failure = error;
  }
  // Keep the completed checks when a later step fails, including interactive passkeys.
  report.status = failure ? "failed" : "passed";
  await writeFile(values.evidence, JSON.stringify(report, null, 2) + "\n", { flag: "wx" });
  if (failure) throw failure;
  console.log(JSON.stringify(report, null, 2));
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main().catch(error => { console.error(error); process.exitCode = 1; });
}
