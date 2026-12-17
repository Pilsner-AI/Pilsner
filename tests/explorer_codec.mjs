#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [binaryArg, workspaceArg, releaseArg, currentArg, flag, ...extra] = process.argv.slice(2);
assert.ok(binaryArg && workspaceArg && releaseArg && currentArg &&
  (!flag || flag === "--live-download") && !extra.length,
  "Usage: tests/explorer_codec.mjs PILSNER WORKSPACE_WITH_NODE_MODULES PASEO_0_20_1 PASEO_MAIN_PIN [--live-download]");

const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(currentArg)],
];
const workspace = resolve(workspaceArg);
const require = createRequire(join(workspace, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const fixture = mkdtempSync(join(tmpdir(), "pilsner-explorer-codec-"));
const binary = resolve(binaryArg);
const home = join(fixture, "home");
const cwd = join(fixture, "Fixture workspace");
const endpoint = join(home, "runtime/endpoint.json");
const env = {
  HOME: home, TMPDIR: fixture, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", TOKIO_WORKER_THREADS: "2",
};
const session = (message) => ({ type: "session", message });
const download = "file_download_token";
const validators = [];
let daemon;
let stopped;
let ws;

function validate(direction, frame) {
  const type = frame.message?.type ?? frame.type;
  for (const { label, schemas } of validators) {
    const result = schemas[direction].safeParse(frame);
    const issues = result.success ? "" : result.error.issues
      .map(({ code, path }) => code + " at " + path.join(".")).join(", ");
    assert.ok(result.success, label + " rejected " + type + ": " + issues);
  }
  return frame;
}

function cli(...args) {
  try {
    execFileSync(binary, ["--home", home, "--json", ...args], { env, cwd, timeout: 20_000, stdio: "ignore" });
  } catch {
    throw new Error("Fixture CLI failed: " + args.slice(0, 2).join(" "));
  }
}

function receive(label, match) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish(new Error("Timed out waiting for " + label)), 10_000);
    const closed = () => finish(new Error("Fixture WebSocket closed during " + label));
    function message(data, isBinary) {
      if (isBinary) return;
      try {
        const frame = JSON.parse(data.toString());
        if (frame.type === "hello.rejected") throw new Error("Fixture browser hello was rejected");
        if (match(frame.message)) finish(null, validate("outbound", frame).message);
      } catch (error) {
        finish(error instanceof SyntaxError ? new Error("Invalid JSON during " + label) : error);
      }
    }
    function finish(error, value) {
      clearTimeout(timer);
      ws.off("message", message);
      ws.off("close", closed);
      ws.off("error", closed);
      if (error) reject(error);
      else resolve(value);
    }
    ws.on("message", message);
    ws.on("close", closed);
    ws.on("error", closed);
  });
}

async function request(type, response, fields) {
  const requestId = randomUUID();
  const frame = validate("inbound", session({ type, requestId, cwd, ...fields }));
  const reply = receive(response, (message) => message?.payload?.requestId === requestId);
  ws.send(JSON.stringify(frame));
  const message = await reply;
  assert.equal(message.type, response);
  assert.equal(message.payload.cwd, cwd);
  return message.payload;
}

async function entry(action, fields, resultPath, success = true) {
  const method = "fs.entry." + action;
  const payload = await request(method + ".request", method + ".response", fields);
  const resultField = { create: "path", rename: "renamedPath", duplicate: "duplicatedPath" }[action];
  const echoed = action === "create" ? "parentPath" : "path";
  assert.equal(payload[echoed], fields[echoed]);
  assert.equal(payload.success, success, method);
  if (resultField) assert.equal(payload[resultField], resultPath);
  if (success) assert.equal(payload.error, null);
  else assert.ok(typeof payload.error === "string" && payload.error.trim(), method + " returned no error");
}

try {
  for (const [label, sha, repo] of pins) {
    const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", timeout: 10_000 }).trim();
    assert.equal(git("rev-parse", "HEAD"), sha, "Wrong Paseo " + label + " pin");
    assert.equal(git("status", "--porcelain", "--untracked-files=all", "--", "packages/protocol"), "",
      "Paseo " + label + " protocol sources have local changes");
    // Bundle the pinned sources with installed tooling without building in either checkout.
    const outfile = join(fixture, "protocol-" + label + ".mjs");
    await build({
      entryPoints: [join(repo, "packages/protocol/src/messages.ts")],
      outfile, bundle: true, platform: "node", format: "esm", nodePaths: [join(workspace, "node_modules")],
    });
    const { WSInboundMessageSchema, WSOutboundMessageSchema } = await import(pathToFileURL(outfile));
    validators.push({ label, schemas: { inbound: WSInboundMessageSchema, outbound: WSOutboundMessageSchema } });
  }

  const sample = { cwd, path: "notes.bin", requestId: randomUUID() };
  validate("inbound", session({ type: download + "_request", ...sample }));
  for (const fields of [
    { token: "synthetic-token", fileName: "notes.bin", mimeType: "application/octet-stream", size: 4, error: null },
    { token: null, fileName: null, mimeType: null, size: null, error: "File not found" },
  ]) validate("outbound", session({ type: download + "_response", payload: { ...sample, ...fields } }));

  mkdirSync(home, { mode: 0o700 });
  mkdirSync(cwd, { mode: 0o700 });
  const providers = Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
    .map((name) => [name, { disabled: true }]));
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers }), { mode: 0o600 });
  daemon = spawn(binary, ["--home", home, "daemon", "run"], { env, cwd, stdio: "ignore" });
  stopped = new Promise((resolve) => {
    daemon.once("exit", resolve);
    daemon.once("error", () => resolve(-1));
  });
  // Allow a cold database the same startup window as the Rust daemon fixtures.
  const deadline = Date.now() + 120_000;
  while (!existsSync(endpoint) && Date.now() < deadline && daemon.pid &&
    daemon.exitCode === null && daemon.signalCode === null) await delay(50);
  assert.ok(existsSync(endpoint), "Fixture daemon did not publish an endpoint: " +
    (daemon.signalCode ?? daemon.exitCode ?? (daemon.pid ? "startup timeout" : "spawn failed")));
  const { listen, pid } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.equal(pid, daemon.pid);
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  cli("workspace", "create", cwd);

  const origin = "https://workspace.example";
  ws = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000, origin });
  await once(ws, "open");
  ws.on("error", () => {});
  const hello = validate("inbound", {
    type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "browser",
    auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8").trim() },
  });
  const ready = receive("server_info", (message) => message?.type === "status" && message.payload?.status === "server_info");
  ws.send(JSON.stringify(hello));
  await ready;

  const bytes = Buffer.from([0, 255, 42, 128]);
  const createFile = { parentPath: ".", name: "notes.bin", kind: "file" };
  const read = (path) => readFileSync(join(cwd, path));
  const has = (path) => existsSync(join(cwd, path));
  await entry("create", createFile, "notes.bin");
  assert.equal(read("notes.bin").length, 0);
  writeFileSync(join(cwd, "notes.bin"), bytes);
  await entry("create", createFile, null, false);
  assert.deepEqual(read("notes.bin"), bytes);
  await entry("rename", { path: "notes.bin", name: "draft.bin" }, "draft.bin");
  assert.ok(!has("notes.bin"));
  assert.deepEqual(read("draft.bin"), bytes);
  await entry("duplicate", { path: "draft.bin" }, "draft copy.bin");
  assert.deepEqual(read("draft copy.bin"), bytes);
  await entry("delete", { path: "draft copy.bin" });
  assert.ok(!has("draft copy.bin"));
  assert.deepEqual(read("draft.bin"), bytes);

  await entry("create", { parentPath: ".", name: "folder.name", kind: "directory" }, "folder.name");
  await entry("create", { parentPath: "folder.name", name: "nested", kind: "directory" }, "folder.name/nested");
  const leaf = "folder.name/nested/payload.bin";
  writeFileSync(join(cwd, leaf), bytes);
  await entry("duplicate", { path: "folder.name" }, "folder.name copy");
  assert.deepEqual(read("folder.name copy/nested/payload.bin"), bytes);
  await entry("rename", { path: "folder.name copy", name: "renamed" }, "renamed");
  assert.ok(!has("folder.name copy"));
  assert.deepEqual(read("renamed/nested/payload.bin"), bytes);
  await entry("delete", { path: "renamed" });
  assert.ok(!has("renamed"));
  assert.deepEqual(read(leaf), bytes);

  if (flag === "--live-download") {
    const reply = await request(download + "_request", download + "_response", { path: "draft.bin" });
    assert.equal(reply.path, "draft.bin");
    assert.ok(reply.error === null, "Live download request failed");
    assert.ok(typeof reply.token === "string" && reply.token.length > 0, "Expected a download token");
    assert.equal(reply.fileName, "draft.bin");
    assert.equal(reply.size, bytes.length);
    const retrieve = (token, from) => fetch("http://" + listen + "/api/files/download?token=" +
      encodeURIComponent(token), { headers: { Origin: from }, signal: AbortSignal.timeout(10_000) });
    const allowed = await retrieve(reply.token, origin);
    assert.equal(allowed.status, 200);
    assert.equal(allowed.headers.get("access-control-allow-origin"), origin);
    assert.equal(allowed.headers.get("vary"), "Origin");
    assert.deepEqual(Buffer.from(await allowed.arrayBuffer()), bytes);
    const other = await request(download + "_request", download + "_response", { path: "draft.bin" });
    assert.ok(other.token);
    const denied = await retrieve(other.token, "https://unrelated.example");
    assert.equal(denied.status, 403);
    assert.equal(denied.headers.get("access-control-allow-origin"), null);
    assert.equal((await retrieve(other.token, origin)).status, 403, "A refused token was reusable");
    const missing = await request(download + "_request", download + "_response", { path: "missing.bin" });
    assert.equal(missing.token, null);
    assert.ok(missing.error);
  }
} finally {
  ws?.terminate();
  if (daemon?.pid && daemon.exitCode === null && daemon.signalCode === null) {
    daemon.kill("SIGTERM");
    const forced = setTimeout(() => daemon.kill("SIGKILL"), 5000);
    await stopped;
    clearTimeout(forced);
  }
  rmSync(fixture, { recursive: true, force: true });
}

console.log("PASS: Paseo 0.20.1 and main pins accepted live file and folder explorer requests and replies");
console.log(flag === "--live-download" ? "PASS: live download token request and reply" :
  "PASS: synthetic download token request and replies; live download was not tested");
