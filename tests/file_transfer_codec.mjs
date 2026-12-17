#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [binaryArg, depsArg, oldArg, currentArg, ...flags] = process.argv.slice(2);
assert.ok(binaryArg && depsArg && oldArg && currentArg && flags.every((flag) => flag === "--expect-legacy-cap"),
  "Usage: tests/file_transfer_codec.mjs PILSNER WORKSPACE_WITH_NODE_MODULES PASEO_0_20_1 PASEO_0_21_3 [--expect-legacy-cap]");
const baseline = flags.includes("--expect-legacy-cap");
const binary = resolve(binaryArg);
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const fixture = mkdtempSync(join(tmpdir(), "pilsner-transfer-codec-"));
const home = join(fixture, "home");
const cwd = join(fixture, "workspace");
const endpoint = join(home, "runtime/endpoint.json");
const env = { HOME: home, TMPDIR: fixture, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", TOKIO_WORKER_THREADS: "2" };
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(oldArg)],
  ["0.21.3", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(currentArg)],
];
const MiB = 1024 * 1024;
const small = Buffer.from([1, 0, 255, 128, 22]);
const large = Buffer.alloc(9 * MiB + 13);
for (let i = 0; i < large.length; i++) large[i] = (i * 31 + (i >>> 14)) & 255;
const digest = (bytes) => createHash("sha256").update(bytes).digest("hex");
let daemon;
let stopped;

async function loadPin([label, sha, repo]) {
  const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", timeout: 10_000 }).trim();
  assert.equal(git("rev-parse", "HEAD"), sha, "Unexpected pin for " + label);
  assert.equal(git("status", "--porcelain", "--untracked-files=all", "--", "packages/client", "packages/protocol", "packages/relay"), "");
  const entry = (...path) => join(repo, "packages", ...path);
  const protocol = join(fixture, label + "-protocol");
  cpSync(entry("protocol"), protocol, { recursive: true,
    filter: (path) => !/\/(?:dist|node_modules)(?:\/|$)/.test(path) });
  mkdirSync(join(protocol, "node_modules"));
  cpSync(join(deps, "zod-aot"), join(protocol, "node_modules/zod-aot"), { recursive: true, dereference: true });
  execFileSync(process.execPath, [join(protocol, "scripts/generate-validation-aot.mjs")], { cwd: protocol, timeout: 60_000 });
  const outfile = join(fixture, label + ".mjs");
  await build({
    stdin: {
      resolveDir: repo,
      contents: [entry("client/src/daemon-client.ts"), join(protocol, "src/messages.ts"),
        join(protocol, "src/binary-frames/file-transfer.ts")]
        .map((source) => "export * from " + JSON.stringify(source)).join("\n"),
    },
    outfile, bundle: true, platform: "node", format: "esm", nodePaths: [deps],
    banner: { js: "import { createRequire as bundleRequire } from 'node:module'; const require = bundleRequire(import.meta.url);" },
    plugins: [{
      name: "pinned-workspace-imports",
      setup(builder) {
        builder.onResolve({ filter: /^@getpaseo\/(protocol|relay)(\/|$)/ }, ({ path }) => {
          const [, name, ...subpath] = path.split("/");
          const source = join(name === "protocol" ? protocol : entry(name), "src", ...subpath);
          return { path: existsSync(source + ".ts") ? source + ".ts" : join(source, "index.ts") };
        });
      },
    }],
  });
  return import(pathToFileURL(outfile));
}

// The SDK deliberately disables its watchdog on this app path; bound the fixture externally.
async function bounded(promise, label) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("Fixture deadline: " + label)), 20_000);
    })]);
  } finally {
    clearTimeout(timer);
  }
}

async function checkPin([label], codec, listen, credential) {
  const { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema, decodeFileTransferFrame, FileTransferOpcode } = codec;
  const sent = [];
  const replies = [];
  const frames = new Map();
  const issues = [];
  let socket;
  let pingWhenLargeStarts;
  let ping;
  function validate(schema, value) {
    const check = schema.safeParse(value);
    if (!check.success) issues.push((value.message?.type ?? value.type) + ": " +
      check.error.issues.map(({ code, path }) => code + " at " + path.join(".")).join(", "));
  }
  class Wire extends WebSocket {
    send(bytes, ...args) {
      if (typeof bytes === "string") {
        const frame = JSON.parse(bytes);
        validate(WSInboundMessageSchema, frame);
        if (frame.message?.type === "file_explorer_request") sent.push(frame.message);
      }
      return super.send(bytes, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: (url) => {
      socket = new Wire(url, { handshakeTimeout: 5000 });
      socket.on("message", (raw, binaryMessage) => {
        if (!binaryMessage) {
          const frame = JSON.parse(raw.toString());
          if (["file_explorer_response", "pong"].includes(frame.message?.type)) {
            validate(WSOutboundMessageSchema, frame);
            replies.push(frame.message);
          }
          return;
        }
        const frame = decodeFileTransferFrame(new Uint8Array(raw));
        if (!frame) {
          issues.push("Undecodable binary file transfer frame");
          return;
        }
        const seq = frames.get(frame.requestId) ?? [];
        frames.set(frame.requestId, seq);
        seq.push({ opcode: frame.opcode, bytes: frame.payload.byteLength, metadata: frame.metadata });
        if (pingWhenLargeStarts && frame.opcode === FileTransferOpcode.FileChunk &&
            sent.find(({ requestId }) => requestId === frame.requestId)?.path === "large.bin") {
          pingWhenLargeStarts = false;
          ping = client.ping({ timeoutMs: 10_000 });
          ping.catch(() => {});
        }
      });
      return socket;
    },
  });

  function requestFor(path, cap) {
    const request = sent.at(-1);
    assert.deepEqual([request?.cwd, request?.path, request?.mode, request?.acceptBinary, request?.maxBytes],
      [cwd, path, "file", true, cap]);
    return request.requestId;
  }
  async function read(path, bytes, cap) {
    const result = await bounded(client.readFile(cwd, path, undefined, cap, 0), path);
    const request = requestFor(path, cap);
    const seq = frames.get(request);
    assert.ok(seq?.length >= 3, "Expected Begin, Chunk and End on the negotiated binary channel");
    assert.equal(seq[0].opcode, FileTransferOpcode.FileBegin);
    assert.equal(seq.at(-1).opcode, FileTransferOpcode.FileEnd);
    const chunks = seq.slice(1, -1);
    assert.ok(chunks.every(({ opcode, bytes }) => opcode === FileTransferOpcode.FileChunk && bytes > 0));
    assert.equal(chunks.reduce((sum, chunk) => sum + chunk.bytes, 0), bytes.byteLength);
    const metadata = seq[0].metadata;
    assert.deepEqual([metadata.size, metadata.mime, metadata.encoding], [bytes.byteLength, "application/octet-stream", "binary"]);
    assert.ok(Number.isFinite(Date.parse(metadata.modifiedAt)) && metadata.revision);
    assert.deepEqual([result.path, result.size, result.mime, result.kind, result.revision, result.modifiedAt],
      [path, metadata.size, metadata.mime, "binary", metadata.revision, metadata.modifiedAt]);
    assert.equal(digest(result.bytes), digest(bytes), "SDK did not return the entire payload");
    return result;
  }
  async function refused(path, cap) {
    await assert.rejects(bounded(client.readFile(cwd, path, undefined, cap, 0), "oversize refusal"),
      /too large|size limit|exceed/i);
    const request = requestFor(path, cap);
    assert.ok(!frames.has(request), "Daemon sent bytes before rejecting a client byte cap");
    const reply = replies.find(({ type, payload }) => type === "file_explorer_response" && payload.requestId === request);
    assert.ok(reply?.payload.error, "Expected a correlated JSON rejection");
    assert.deepEqual([reply.payload.cwd, reply.payload.path, reply.payload.file, reply.payload.directory],
      [cwd, path, null, null]);
  }
  try {
    await bounded(client.connect(), "SDK connect");
    await read("small.bin", small, 64 * MiB);
    await refused("small.bin", small.byteLength - 1);
    if (baseline) {
      await refused("large.bin", 64 * MiB);
    } else {
      pingWhenLargeStarts = true;
      await read("large.bin", large, 64 * MiB);
      assert.ok(ping, "Expected to issue a control request during transfer");
      const pong = await bounded(ping, "concurrent ping");
      assert.ok(replies.some(({ type, payload }) => type === "pong" && payload.requestId === pong.requestId));
      await refused("large.bin", 8 * MiB);
    }
    assert.deepEqual(issues, [], "Pinned protocol rejected a transfer frame");
    console.log("PASS: " + label + (baseline ? " small transfer and baseline large-file refusal" :
      " small and >8 MiB binary transfers, exact size and digest, client caps, and concurrent ping"));
  } finally {
    socket?.terminate();
    await client.close();
  }
}

try {
  symlinkSync(deps, join(fixture, "node_modules"), "dir");
  mkdirSync(home, { mode: 0o700 });
  mkdirSync(cwd, { mode: 0o700 });
  const providers = Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
    .map((name) => [name, { disabled: true }]));
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers }), { mode: 0o600 });
  writeFileSync(join(cwd, "small.bin"), small);
  writeFileSync(join(cwd, "large.bin"), large);
  daemon = spawn(binary, ["--home", home, "daemon", "run"], { env, cwd, stdio: "ignore" });
  stopped = new Promise((resolve) => {
    daemon.once("exit", resolve);
    daemon.once("error", () => resolve(-1));
  });
  const deadline = Date.now() + 120_000;
  while (!existsSync(endpoint) && Date.now() < deadline && daemon.pid && daemon.exitCode === null) await delay(50);
  assert.ok(existsSync(endpoint), "Fixture daemon did not publish an endpoint");
  const { listen, pid } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.equal(pid, daemon.pid);
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  execFileSync(binary, ["--home", home, "--json", "workspace", "create", cwd], { env, cwd, timeout: 20_000, stdio: "ignore" });
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  for (const pin of pins) await checkPin(pin, await loadPin(pin), listen, credential);
} finally {
  if (daemon?.pid && daemon.exitCode === null && daemon.signalCode === null) {
    daemon.kill("SIGTERM");
    const forced = setTimeout(() => daemon.kill("SIGKILL"), 5000);
    await stopped;
    clearTimeout(forced);
  }
  rmSync(fixture, { recursive: true, force: true });
}
