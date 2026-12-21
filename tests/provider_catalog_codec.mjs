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

const [binaryArg, modulesArg, oldArg, currentArg, ...rest] = process.argv.slice(2);
assert.ok(binaryArg && modulesArg && oldArg && currentArg && !rest.length,
  "Usage: tests/provider_catalog_codec.mjs PILSNER WORKSPACE_WITH_NODE_MODULES PASEO_0_20_1 PASEO_0_21_3");
const binary = resolve(binaryArg);
const modules = resolve(modulesArg);
const require = createRequire(join(modules, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(oldArg)],
  ["0.21.3", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(currentArg)],
];
const fixture = mkdtempSync(join(tmpdir(), "pilsner-provider-codec-"));
const home = join(fixture, "home");
const cwd = join(fixture, "workspace");
const endpoint = join(home, "runtime/endpoint.json");
const clock = "2027-01-01T00:00:00.000Z";
const privateField = "synthetic-private-fixture-field";
const validators = [];
const catalogRequest = "list_available_providers_request";
const catalogResponse = "list_available_providers_response";
const usageRequest = "provider.usage.list.request";
const usageResponse = "provider.usage.list.response";
const session = (message) => ({ type: "session", message });
const env = {
  HOME: home, TMPDIR: fixture, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", TOKIO_WORKER_THREADS: "2",
};
let daemon;
let stopped;
let socket;

function validate(direction, frame, shouldAccept = true) {
  for (const { version, schemas } of validators) {
    const result = schemas[direction].safeParse(frame);
    const issues = result.success ? "" : result.error.issues
      .map(({ code, path }) => code + " at " + path.join(".")).join(", ");
    const type = frame.message?.type ?? frame.type;
    assert.equal(result.success, shouldAccept, version + " " + type + ": " + issues);
  }
  return frame;
}

function receive(label, match) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => finish(new Error("Timed out waiting for " + label)), 15_000);
    const closed = () => finish(new Error("Fixture socket closed during " + label));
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
      socket.off("message", message);
      socket.off("close", closed);
      socket.off("error", closed);
      if (error) reject(error);
      else resolve(value);
    }
    socket.on("message", message);
    socket.on("close", closed);
    socket.on("error", closed);
  });
}

async function request(type, response) {
  const requestId = randomUUID();
  const frame = validate("inbound", session({ type, requestId }));
  const waiting = receive(response, (message) =>
    message?.type === response || message?.payload?.requestId === requestId);
  socket.send(JSON.stringify(frame));
  const message = await waiting;
  assert.equal(message.type, response);
  assert.equal(message.payload.requestId, requestId);
  assert.ok(Number.isFinite(Date.parse(message.payload.fetchedAt)), response + " timestamp is invalid");
  return message.payload;
}

try {
  for (const [version, sha, repo] of pins) {
    const git = (...args) => execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", timeout: 10_000 }).trim();
    assert.equal(git("rev-parse", "HEAD"), sha, "Wrong Paseo " + version + " pin");
    assert.equal(git("status", "--porcelain", "--untracked-files=all", "--", "packages/protocol"), "",
      "Paseo " + version + " protocol sources have local changes");
    const outfile = join(fixture, "protocol-" + version + ".mjs");
    await build({
      entryPoints: [join(repo, "packages/protocol/src/messages.ts")],
      outfile, bundle: true, platform: "node", format: "esm", nodePaths: [join(modules, "node_modules")],
    });
    const { WSInboundMessageSchema, WSOutboundMessageSchema } = await import(pathToFileURL(outfile));
    validators.push({ version, schemas: { inbound: WSInboundMessageSchema, outbound: WSOutboundMessageSchema } });
  }

  const sampleRequestId = randomUUID();
  for (const [type, response, payload] of [
    [catalogRequest, catalogResponse, { error: null, providers: [{ provider: "fixture", available: true }] }],
    [usageRequest, usageResponse, { providers: [{
      providerId: "codex", displayName: "Synthetic Codex", status: "available", planLabel: null,
      windows: [{ id: "weekly", label: "Weekly", usedPct: 23.5, remainingPct: 76.5 }],
    }] }],
  ]) {
    validate("inbound", session({ type, requestId: sampleRequestId }));
    validate("inbound", session({ type }), false);
    validate("outbound", session({ type: response, payload: { ...payload, requestId: sampleRequestId, fetchedAt: clock } }));
    validate("outbound", session({ type: response, payload: { ...payload, requestId: sampleRequestId } }), false);
  }

  mkdirSync(home, { mode: 0o700 });
  mkdirSync(cwd, { mode: 0o700 });
  mkdirSync(join(home, "data"), { mode: 0o700 });
  const executable = join(fixture, "fixture-provider");
  const invoked = join(cwd, "provider-ran");
  writeFileSync(executable, "#!/bin/sh\n: >provider-ran\nexit 1\n", { mode: 0o700 });
  const providers = Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
    .map((name) => [name, { disabled: true }]));
  Object.assign(providers, {
    "fixture-ready": { adapter: "acp", command: executable, probe: false },
    "fixture-off": { adapter: "acp", command: executable, disabled: true, probe: false },
    "fixture-missing": { adapter: "acp", command: join(fixture, "missing-provider"), probe: false },
  });
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers }), { mode: 0o600 });
  writeFileSync(join(home, "data/usage-sources.json"), JSON.stringify({ version: 1, accounts: [
    { source: "codex", key: "fixture", label: "Synthetic account", planLabel: "Fixture plan", fixture: {
      email: privateField, rate_limit: { primary_window: { used_percent: 23.5, limit_window_seconds: 18000 } },
    } },
    { source: "zai", key: "empty", fixture: {} },
    { source: "claude", key: "manual", manual: true, fixture: { five_hour: { utilization: 50 } } },
  ] }), { mode: 0o600 });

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

  socket = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
  await once(socket, "open");
  socket.on("error", () => {});
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  const hello = validate("inbound", {
    type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "browser",
    capabilities: { all_providers: true },
    auth: { kind: "localCredential", token: credential },
  });
  const ready = receive("server_info", (message) =>
    message?.type === "status" && message.payload?.status === "server_info");
  socket.send(JSON.stringify(hello));
  await ready;

  const catalog = await request(catalogRequest, catalogResponse);
  assert.equal(catalog.error, null);
  const available = Object.fromEntries(catalog.providers.map(({ provider, available }) => [provider, available]));
  assert.equal(available["fixture-ready"], true);
  assert.equal(available["fixture-off"], false);
  assert.equal(available["fixture-missing"], false);

  const usage = await request(usageRequest, usageResponse);
  assert.ok(!JSON.stringify(usage).includes(privateField), "Usage leaked a source-only field");
  assert.ok(!JSON.stringify([catalog, usage]).includes(credential), "A response leaked the fixture credential");
  assert.deepEqual(usage.providers.map((provider) => [provider.providerId, provider.status]), [
    ["codex", "available"], ["zai", "unavailable"],
  ]);
  const [codex, zai] = usage.providers;
  assert.equal(codex.displayName, "Codex (Synthetic account)");
  assert.equal(codex.planLabel, "Fixture plan");
  assert.equal(codex.windows[0].usedPct, 23.5);
  assert.equal(codex.windows[0].remainingPct, 76.5);
  assert.equal(codex.windows[0].durationSeconds, 18000);
  assert.ok(zai.error && !zai.windows.length);
  assert.ok(!existsSync(invoked), "An unprobed provider was invoked");
} finally {
  socket?.terminate();
  if (daemon?.pid && daemon.exitCode === null && daemon.signalCode === null) {
    daemon.kill("SIGTERM");
    const forced = setTimeout(() => daemon.kill("SIGKILL"), 5000);
    await stopped;
    clearTimeout(forced);
  }
  rmSync(fixture, { recursive: true, force: true });
}

console.log("PASS: Paseo 0.20.1 and 0.21.3 accepted synthetic and live provider catalog and usage frames");
