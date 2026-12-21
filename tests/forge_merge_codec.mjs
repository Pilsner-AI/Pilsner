#!/usr/bin/env node
// Called by forge_merge_journey.py while its synthetic GitHub daemon is running.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [depsArg, releaseArg, mainArg, listen, cwd, mode] = process.argv.slice(2);
const credential = process.env.FORGE_FIXTURE_CREDENTIAL;
assert.ok(depsArg && releaseArg && mainArg && listen && cwd && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
];
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const scratch = mkdtempSync(join(tmpdir(), "pilsner-forge-merge-codec-"));
const calls = mode === "--remote" ? [
  ["checkout_push_request", (client, id) => client.checkoutPush(cwd, id)],
  ["checkout_pull_request", (client, id) => client.checkoutPull(cwd, id)],
] : [
  ["checkout_pr_merge_request", (client, id) => client.checkoutPrMerge(cwd, { method: "squash" }, id)],
  ["checkout.forge.set_auto_merge.request",
    (client, id) => client.checkoutForgeSetAutoMerge(cwd, { enabled: true, method: "rebase" }, id), true],
  ["checkout.github.set_auto_merge.request",
    (client, id) => client.checkoutGithubSetAutoMerge(cwd, { enabled: false }, id), false],
];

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
        if (calls.some(([kind]) => kind === frame.message?.type)) sent.set(frame.message.requestId, frame);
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
    for (const [kind, invoke, enabled] of calls) {
      const id = randomUUID();
      const result = await invoke(client, id);
      assert.equal(WSInboundMessageSchema.parse(sent.get(id)).message.type, kind);
      assert.equal(WSOutboundMessageSchema.parse(received.get(id)).message.type,
        kind.replace(/request$/, "response"));
      assert.deepEqual(result, {
        cwd, requestId: id, success: true, error: null, ...(enabled === undefined ? {} : { enabled }),
      });
    }
    console.log("PASS: " + label + " SDK exercised " +
      (mode === "--remote" ? "Git push and pull" : "all three forge write routes"));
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
