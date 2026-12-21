#!/usr/bin/env node
// Use the pinned Paseo framing and codecs against the live Pilsner daemon.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [binaryArg, oldArg, currentArg] = process.argv.slice(2);
assert.ok(binaryArg && oldArg && currentArg,
  "Usage: node tests/frame_transport.mjs PILSNER PASEO_0_20_1 PASEO_0_21_3");
const binary = resolve(binaryArg);
const { transformSync } = createRequire(import.meta.url)(process.env.PILSNER_ESBUILD_MODULE ?? "esbuild");
const pins = [
  ["0.20.1", oldArg, "ccec0727196aa4790a681349656ac01bdd51100e"],
  ["0.21.3", currentArg, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
];
const root = mkdtempSync(join(tmpdir(), "pilsner-frame-transport-"));
const home = join(root, "home");
const endpoint = join(home, "runtime/endpoint.json");
const env = { HOME: home, TMPDIR: root, PATH: "/usr/bin:/bin", LANG: "C.UTF-8", TOKIO_WORKER_THREADS: "2" };
const CHUNK_OPCODE = 0x31;
const START = 1;
const END = 2;
const ENCODED = 4;
const KiB = 1024;
const CODEC = "deflate-raw";
let daemon;
let stopped;

async function bounded(promise, label) {
  const timeout = Promise.withResolvers();
  const timer = setTimeout(() => timeout.reject(new Error("Timed out: " + label)), 15_000);
  try {
    return await Promise.race([promise, timeout.promise]);
  } finally {
    clearTimeout(timer);
  }
}

async function protocol([label, repo, pin]) {
  const folder = join(root, label);
  mkdirSync(folder);
  writeFileSync(join(folder, "package.json"), '{"type":"module"}');
  for (const path of ["frame-transport", "node-frame-codec", "websocket-message-limit", "binary-frames/host-route"]) {
    const output = join(folder, path + ".js");
    mkdirSync(dirname(output), { recursive: true });
    const source = execFileSync("git", [
      "-C", resolve(repo), "show", pin + ":packages/protocol/src/" + path + ".ts",
    ], { encoding: "utf8", timeout: 10_000 });
    writeFileSync(output, transformSync(source, { loader: "ts", format: "esm", target: "node24" }).code);
  }
  return {
    ...await import(pathToFileURL(join(folder, "frame-transport.js"))),
    ...await import(pathToFileURL(join(folder, "node-frame-codec.js"))),
  };
}

function wireFrame(message) {
  return JSON.stringify({ type: "session", message });
}

function request(requestId) {
  return wireFrame({
    type: "pilsner.request", action: "workspace.list", args: {}, requestId, idempotencyKey: randomUUID(),
  });
}

function readHeaders(frames) {
  return frames.filter((frame) => typeof frame !== "string" && frame[0] === CHUNK_OPCODE)
    .map((frame) => Array.from(frame.subarray(0, 4)));
}

function requireChunks(frames, encoded) {
  const headers = readHeaders(frames);
  assert.ok(headers.length > 1, "Expected multiple transport chunks");
  assert.deepEqual(headers.map(([, version, kind, flags], index) => [version, kind, flags]),
    headers.map((_, index) => [1, 0, (encoded ? ENCODED : 0)
      | (index === 0 ? START : 0) | (index === headers.length - 1 ? END : 0)]));
}

class Peer {
  constructor(codec, url, token, { chunking = false, encoded = false } = {}) {
    this.socket = new WebSocket(url);
    this.socket.binaryType = "arraybuffer";
    this.inbound = [];
    this.outbound = [];
    this.turn = [];
    this.ready = Promise.withResolvers();
    this.closed = Promise.withResolvers();
    this.transport = new codec.FrameTransport({
      frameBytes: 128 * KiB,
      send: (frame) => {
        this.outbound.push(frame);
        this.socket.send(frame);
        return Promise.resolve();
      },
      deliver: (frame) => this.deliver(frame),
      onProtocolError: (error) => { this.failure = error; },
    });
    this.socket.addEventListener("open", () => {
      const capabilities = {
        ...(chunking ? { binary_chunking_v1: true } : {}),
        ...(encoded ? { frame_codecs: [CODEC] } : {}),
      };
      this.socket.send(JSON.stringify({
        type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "cli",
        auth: { kind: "localCredential", token },
        ...((chunking || encoded) ? { capabilities } : {}),
      }));
    }, { once: true });
    this.socket.addEventListener("close", ({ code }) => this.closed.resolve(code), { once: true });
    this.socket.addEventListener("error", () => { this.failure = new Error("Fixture socket failed"); });
    this.socket.addEventListener("message", ({ data }) => {
      const frame = typeof data === "string" ? data : new Uint8Array(data);
      if (!this.handshake) {
        try {
          assert.equal(typeof frame, "string", "server_info must be plain JSON");
          const hello = JSON.parse(frame).message;
          assert.equal(hello?.type, "status");
          assert.equal(hello.payload?.status, "server_info");
          assert.deepEqual(hello.payload.features?.frameCodecs, [CODEC]);
          assert.equal(hello.payload.features?.binaryChunkingV1, true);
          this.transport.enabled = chunking;
          if (encoded) {
            this.transport.codec = codec.selectFrameCodec(
              hello.payload.features.frameCodecs,
              [codec.createNodeDeflateRawCodec({ asyncThresholdBytes: 1 })],
            );
            assert.equal(this.transport.codec?.id, CODEC);
          }
          this.handshake = true;
          this.ready.resolve();
        } catch (error) { this.ready.reject(error); }
        return;
      }
      this.inbound.push(frame);
      try {
        Promise.resolve(this.transport.receive(frame)).catch((error) => { this.failure = error; });
      } catch (error) { this.failure = error; }
    });
  }

  deliver(frame) {
    if (typeof frame !== "string") {
      this.failure = new Error("Expected decoded text");
      return;
    }
    const message = JSON.parse(frame).message;
    const expected = this.turn[0];
    if (!expected || message?.payload?.requestId !== expected.id) {
      if (this.turn.some((item) => item.id === message?.payload?.requestId)) {
        expected.result.reject(new Error("Logical replies arrived out of order"));
      }
      return;
    }
    this.turn.shift();
    expected.result.resolve(message);
  }

  async exchange(ids) {
    this.inbound = [];
    this.outbound = [];
    const replies = ids.map((id) => {
      const result = Promise.withResolvers();
      this.turn.push({ id, result });
      return result.promise;
    });
    const send = Promise.all(ids.map((id) => this.transport.send(request(id))));
    const answers = await bounded(Promise.all([send, Promise.all(replies)]), "ordered RPC responses");
    assert.ok(!this.failure);
    for (const reply of answers[1]) assert.equal(reply.type, "pilsner.response");
    return answers[1];
  }

  close() {
    if (this.socket.readyState < WebSocket.CLOSING) this.socket.close();
  }
}

async function exercise(label, codec, url, token) {
  const peers = [];
  async function connect(options) {
    const peer = new Peer(codec, url, token, options);
    peers.push(peer);
    await bounded(peer.ready.promise, "plain " + label + " server_info");
    return peer;
  }
  try {
    const raw = await connect({ chunking: true });
    const encoded = await connect({ chunking: true, encoded: true });
    const legacy = await connect();
    const deflateOnly = await connect({ encoded: true });
    const large = randomBytes(550 * KiB).toString("base64") + "x".repeat(256 * KiB);
    const small = "compressible-".repeat(300);

    await raw.exchange([large, "after-raw"]);
    requireChunks(raw.outbound, false);
    requireChunks(raw.inbound, false);
    await encoded.exchange([large, "after-encoded"]);
    requireChunks(encoded.outbound, true);
    requireChunks(encoded.inbound, true);
    await legacy.exchange([small]);
    assert.equal(readHeaders(legacy.outbound).length + readHeaders(legacy.inbound).length, 0);
    await deflateOnly.exchange([small, "after-deflate"]);
    const single = [[1, 0, START | END | ENCODED]];
    assert.deepEqual(readHeaders(deflateOnly.outbound).map((header) => header.slice(1)), single);
    assert.deepEqual(readHeaders(deflateOnly.inbound).map((header) => header.slice(1)), single);

    const result = Promise.withResolvers();
    raw.turn.push({ id: "invalid-envelope", result });
    await raw.transport.send(wireFrame({ type: "pilsner.request", requestId: "invalid-envelope" }));
    const refused = await bounded(result.promise, "malformed envelope refusal");
    assert.equal(refused.type, "error");

    // A deliberately unsupported transport version must close only this socket.
    raw.socket.send(Uint8Array.of(CHUNK_OPCODE, 0, 0, START | END));
    assert.equal(await bounded(raw.closed.promise, "invalid frame close"), 1002);
    await encoded.exchange(["other-socket-is-healthy"]);
    await legacy.exchange(["legacy-still-healthy"]);
    console.log("PASS Paseo " + label + ": plain negotiation, legacy, ordered raw and encoded chunks, and refusal");
  } finally {
    for (const peer of peers) peer.close();
  }
}

try {
  const codecs = [];
  for (const pin of pins) {
    codecs.push(await protocol(pin));
  }
  mkdirSync(home, { mode: 0o700 });
  const providers = Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
    .map((name) => [name, { disabled: true, probe: false }]));
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers }), { mode: 0o600 });
  daemon = spawn(binary, ["--home", home, "daemon", "run"], { env, cwd: root, stdio: "ignore" });
  stopped = new Promise((ok) => {
    daemon.once("exit", ok);
    daemon.once("error", ok);
  });
  const deadline = Date.now() + 120_000;
  while (!existsSync(endpoint) && daemon.pid && daemon.exitCode === null && Date.now() < deadline) await delay(30);
  assert.ok(existsSync(endpoint), "Fixture daemon did not publish an endpoint");
  const { listen, pid } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.equal(pid, daemon.pid);
  assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
  const token = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  for (let index = 0; index < pins.length; index += 1) {
    await exercise(pins[index][0], codecs[index], "ws://" + listen + "/ws", token);
  }
} finally {
  if (daemon?.pid && daemon.exitCode === null && daemon.signalCode === null) {
    daemon.kill("SIGTERM");
    const forced = setTimeout(() => daemon.kill("SIGKILL"), 5_000);
    await stopped;
    clearTimeout(forced);
  }
  rmSync(root, { recursive: true, force: true });
}
