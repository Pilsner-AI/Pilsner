#!/usr/bin/env node
// Called by forge_create_journey.py while its synthetic GitHub daemon is running.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [depsArg, releaseArg, mainArg, listen, cwd, id, inputArg, resultArg] = process.argv.slice(2);
const credential = process.env.FORGE_FIXTURE_CREDENTIAL;
assert.ok(depsArg && releaseArg && mainArg && listen && cwd && id && inputArg && resultArg && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
];
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const scratch = mkdtempSync(join(tmpdir(), "pilsner-forge-create-codec-"));
const input = JSON.parse(inputArg);
const saved = JSON.parse(resultArg);
const kind = "checkout_pr_create_request";
const response = "checkout_pr_create_response";

async function loadPin([label, sha, repo]) {
  const git = (...args) => execFileSync("/usr/bin/git", ["-C", repo, ...args], { encoding: "utf8", timeout: 10_000 }).trim();
  assert.equal(git("rev-parse", "HEAD"), sha);
  assert.equal(git("status", "--porcelain", "--untracked-files=all", "--",
    "packages/client", "packages/protocol", "packages/relay"), "");
  const pkg = (...parts) => join(repo, "packages", ...parts);
  const protocol = join(scratch, label + "-protocol");
  // The upstream generator patches zod-aot, so stage it with the pinned protocol.
  cpSync(pkg("protocol"), protocol, { recursive: true,
    filter: (path) => !/\/(?:dist|node_modules)(?:\/|$)/.test(path) });
  mkdirSync(join(protocol, "node_modules"));
  cpSync(join(deps, "zod-aot"), join(protocol, "node_modules/zod-aot"), { recursive: true, dereference: true });
  execFileSync(process.execPath, [join(protocol, "scripts/generate-validation-aot.mjs")], { cwd: protocol, timeout: 60_000 });
  const outfile = join(scratch, label + ".mjs");
  await build({
    stdin: {
      resolveDir: repo,
      contents: [pkg("client/src/daemon-client.ts"), join(protocol, "src/messages.ts")]
        .map((path) => "export * from " + JSON.stringify(path)).join("\n"),
    },
    outfile, bundle: true, platform: "node", format: "esm", nodePaths: [deps],
    banner: { js: "import { createRequire as bundleRequire } from 'node:module'; const require = bundleRequire(import.meta.url);" },
    plugins: [{ name: "pinned-protocol-imports", setup(builder) {
      builder.onResolve({ filter: /^@getpaseo\/(protocol|relay)(\/|$)/ }, ({ path }) => {
        const [, name, ...subpath] = path.split("/");
        const source = join(name === "protocol" ? protocol : pkg(name), "src", ...subpath);
        return { path: existsSync(source + ".ts") ? source + ".ts" : join(source, "index.ts") };
      });
    } }],
  });
  return import(pathToFileURL(outfile));
}

async function runSdk(label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }) {
  const sent = new Map();
  const received = new Map();
  class Wire extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (kind === frame.message?.type) sent.set(frame.message.requestId, frame);
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: (url) => {
      const socket = new Wire(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const id = frame.message?.payload?.requestId;
        if (sent.has(id)) received.set(id, frame);
      });
      return socket;
    },
  });
  try {
    await client.connect();
    async function request(intent) {
      const result = await client.checkoutPrCreate(cwd, intent, id);
      assert.deepEqual(WSInboundMessageSchema.parse(sent.get(id)).message,
        { type: kind, cwd, requestId: id, ...intent });
      const framed = WSOutboundMessageSchema.parse(received.get(id)).message;
      assert.equal(framed.type, response);
      assert.deepEqual(framed.payload, result);
      received.delete(id);
      return result;
    }
    assert.deepEqual(await request(input), saved);
    const refused = await request({ ...input, title: "Different SDK intent" });
    assert.equal(refused.cwd, cwd);
    assert.equal(refused.requestId, id);
    assert.equal(refused.number, null);
    assert.equal(refused.url, null);
    assert.ok(refused.error?.code && refused.error.message);
    assert.ok(!JSON.stringify(refused).includes("forge-fixture-private-marker"));
    console.log("PASS: " + label + " SDK pull request creation replay and changed intent denial");
  } finally {
    await client.close();
  }
}

try {
  symlinkSync(deps, join(scratch, "node_modules"), "dir");
  for (const pin of pins) await runSdk(pin[0], await loadPin(pin));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
