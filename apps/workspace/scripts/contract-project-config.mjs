import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync,
  rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

const scripts = process.env.PILSNER_WORKSPACE_SCRIPTS ?? dirname(fileURLToPath(import.meta.url));
const workspace = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspace)("ws");
const { WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound } =
  await import(new URL("./packages/protocol/dist/messages.js", workspace));

const READ = "read_project_config_request";
const WRITE = "write_project_config_request";
const session = (message) => ({ type: "session", message });
const absent = { ok: true, config: null, revision: null };
const revision = { mtimeMs: 1, size: 10 };

function checkCodec() {
  const identity = { requestId: "fixture", repoRoot: "/synthetic" };
  const config = { worktree: { setup: "echo fixture", extension: 1 }, future: { retained: true } };
  const write = { type: WRITE, ...identity, config, expectedRevision: null };
  assert.deepEqual(inbound.parse(session(write)).message, write);
  for (const raw of [{ ...write, expectedRevision: undefined }, { ...write, expectedRevision: "stale" }]) {
    assert.equal(inbound.safeParse(session(raw)).success, false);
  }
  assert.deepEqual(inbound.parse(session({ type: READ, ...identity })).message.repoRoot, identity.repoRoot);
  for (const [type, payload] of [
    ["read_project_config_response", absent],
    ["read_project_config_response", { ok: false, error: { code: "project_not_found" } }],
    ["read_project_config_response", { ok: false, error: { code: "invalid_project_config" } }],
    ["write_project_config_response", { ok: true, config, revision }],
    ["write_project_config_response", { ok: false, error: { code: "stale_project_config", currentRevision: revision } }],
  ]) {
    assert.deepEqual(outbound.parse(session({ type, payload: { ...identity, ...payload } })).message.payload,
      { ...identity, ...payload });
  }
}

checkCodec();
if (process.argv[2] === "--codec-only") {
  console.log("PASS: frozen project config request and response codecs");
} else {
  assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
  await run(resolve(process.argv[2]));
}

async function run(binary) {
  const fixture = mkdtempSync(join(tmpdir(), "pilsner-project-config-"));
  const home = join(fixture, "home");
  const active = join(fixture, "Active project");
  const legacy = join(fixture, "Legacy project");
  const unknown = join(fixture, "Unregistered project");
  const alias = join(fixture, "Known alias");
  const marker = join(fixture, "command-ran");
  const endpoint = join(home, "runtime/endpoint.json");
  const sockets = new Set();
  const env = { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir(), GIT_CONFIG_NOSYSTEM: "1" };
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    env, encoding: "utf8", timeout: 20_000,
  }));
  const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], {
    env, stdio: "ignore", timeout: 5000,
  });

  function expect(ws, predicate) {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => finish(new Error("Timed out waiting for a project config response")), 10_000);
      const closed = () => finish(new Error("Host closed the fixture socket"));
      function message(data, binary) {
        if (binary) return;
        try {
          const frame = JSON.parse(data.toString());
          if (predicate(frame.message)) finish(null, outbound.parse(frame).message);
        } catch (error) {
          finish(error);
        }
      }
      function finish(error, value) {
        clearTimeout(timeout);
        ws.off("message", message);
        ws.off("close", closed);
        ws.off("error", finish);
        if (error) reject(error);
        else resolve(value);
      }
      ws.on("message", message);
      ws.on("close", closed);
      ws.on("error", finish);
    });
  }

  async function connect() {
    const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
    assert.match(listen, /^127\.0\.0\.1:\d+$/);
    const ws = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
    sockets.add(ws);
    await once(ws, "open");
    const ready = expect(ws, (message) => message?.type === "status" && message.payload.status === "server_info");
    ws.send(JSON.stringify(inbound.parse({
      type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "cli",
      auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8") },
    })));
    await ready;
    return ws;
  }

  async function request(ws, type, fields, malformed = false) {
    const requestId = randomUUID();
    const raw = session({ type, requestId, ...fields });
    const frame = malformed ? raw : inbound.parse(raw);
    const promised = expect(ws, (message) => message?.payload?.requestId === requestId);
    ws.send(JSON.stringify(frame));
    const reply = await promised;
    assert.equal(reply.type, malformed ? "rpc_error" : type.replace(/request$/, "response"));
    return reply.payload;
  }

  const read = (ws, repoRoot) => request(ws, READ, { repoRoot });
  const write = (ws, repoRoot, config, expectedRevision) => request(ws, WRITE, { repoRoot, config, expectedRevision });
  const deny = (reply, code) => {
    assert.equal(reply.ok, false);
    assert.equal(reply.error.code, code);
  };
  const success = (reply, config) => {
    assert.equal(reply.ok, true, JSON.stringify(reply));
    assert.deepEqual(reply.config, config);
    if (config === null) assert.equal(reply.revision, null);
    else {
      assert.ok(Number.isFinite(reply.revision.mtimeMs));
      assert.ok(Number.isSafeInteger(reply.revision.size) && reply.revision.size > 0);
    }
  };

  try {
    mkdirSync(home, { mode: 0o700 });
    for (const directory of [active, legacy, unknown]) {
      mkdirSync(directory, { mode: 0o700 });
      git(directory, "init", "-q", "-b", "main");
      git(directory, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
        "-c", "core.hooksPath=/dev/null", "commit", "--allow-empty", "-qm", "Fixture");
    }
    symlinkSync(active, alias, "dir");
    writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0" }), { mode: 0o600 });
    const nativePath = join(active, "pilsner.json");
    const legacyPath = join(legacy, "paseo.json");
    const migratedPath = join(legacy, "pilsner.json");
    const shell = "touch '" + marker.replaceAll("'", "'\\''") + "'";
    const initial = {
      worktree: { setup: [shell], teardown: shell, extraWorktreeField: ["future"] },
      scripts: { sentinel: { command: shell, vendorField: "retain" } },
      future: { map: [1, false, "three"] },
    };
    const legacyBytes = JSON.stringify(initial, null, 4) + "\n";
    writeFileSync(legacyPath, legacyBytes);
    cli("daemon", "start");
    cli("project", "create", active);
    cli("project", "create", legacy);
    const ws = await connect();
    const peer = await connect();
    const first = await read(ws, alias + "/");
    success(first, null);
    assert.equal(first.hasUncommittedWorktreeSetupChanges, false);
    assert.equal(first.repoRoot, realpathSync(active));
    assert.ok(!existsSync(nativePath));

    deny(await read(ws, unknown), "project_not_found");
    deny(await write(ws, unknown, initial, null), "project_not_found");
    assert.ok(!existsSync(join(unknown, "pilsner.json")));
    const written = await write(ws, active + "/", initial, null);
    success(written, initial);
    assert.equal(written.hasUncommittedWorktreeSetupChanges, true);
    assert.deepEqual(JSON.parse(readFileSync(nativePath, "utf8")), initial);
    assert.ok(!existsSync(join(active, "paseo.json")));
    const readAgain = await read(ws, alias);
    success(readAgain, initial);
    assert.deepEqual(readAgain.revision, written.revision);
    assert.equal(readAgain.hasUncommittedWorktreeSetupChanges, true);
    git(active, "add", "--", "pilsner.json");
    git(active, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "core.hooksPath=/dev/null", "commit", "-qm", "Setup baseline");
    assert.equal((await read(ws, active)).hasUncommittedWorktreeSetupChanges, false);

    const old = await read(ws, legacy);
    success(old, initial);
    assert.ok(!existsSync(migratedPath));
    const converted = { ...old.config, extra: { migrated: true } };
    success(await write(ws, legacy, converted, old.revision), converted);
    assert.equal(readFileSync(legacyPath, "utf8"), legacyBytes);
    assert.deepEqual(JSON.parse(readFileSync(migratedPath, "utf8")), converted);
    success(await read(ws, legacy), converted);

    for (const malformed of [{}, { expectedRevision: "wrong" }, { expectedRevision: { size: -1, mtimeMs: -1 } }]) {
      const rejected = await request(ws, WRITE, { repoRoot: active, config: { forbidden: true }, ...malformed }, true);
      assert.equal(rejected.code, "invalid_request");
    }
    assert.deepEqual(JSON.parse(readFileSync(nativePath, "utf8")), initial);
    const candidates = ["A short edit", "Another edit with distinct bytes"].map((edit) => ({ ...initial, edit }));
    const results = await Promise.all([
      write(ws, active, candidates[0], written.revision),
      write(peer, alias, candidates[1], written.revision),
    ]);
    assert.equal(results.filter((reply) => reply.ok).length, 1);
    const winner = results.findIndex((reply) => reply.ok);
    success(results[winner], candidates[winner]);
    assert.equal(results[winner].hasUncommittedWorktreeSetupChanges, false);
    const stale = results[1 - winner];
    deny(stale, "stale_project_config");
    assert.deepEqual(stale.error.currentRevision, results[winner].revision);
    success(await read(ws, active), candidates[winner]);

    const oversized = { excessive: "x".repeat(300 * 1024) };
    deny(await write(ws, active, oversized, results[winner].revision), "invalid_project_config");
    success(await read(ws, active), candidates[winner]);
    for (const bytes of [JSON.stringify(oversized), "{ malformed"]) {
      writeFileSync(nativePath, bytes);
      deny(await read(ws, active), "invalid_project_config");
      assert.equal(readFileSync(nativePath, "utf8"), bytes);
    }
    assert.ok(!existsSync(marker), "Reading or saving config must not execute its commands");
    console.log("PASS: frozen project config reads, first write, legacy copy, bounds, and stale writes");
  } finally {
    for (const ws of sockets) ws.terminate();
    if (existsSync(endpoint)) {
      cli("daemon", "stop");
      const deadline = Date.now() + 5000;
      while (existsSync(endpoint) && Date.now() < deadline) await delay(50);
      assert.ok(!existsSync(endpoint), "Fixture daemon did not stop");
    }
    rmSync(fixture, { recursive: true, force: true });
  }
}
