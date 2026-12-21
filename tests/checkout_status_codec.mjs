#!/usr/bin/env node
// Called by checkout_status_journey.py against disposable checkouts.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [depsArg, releaseArg, mainArg, listen, fixturePath] = process.argv.slice(2);
const credential = process.env.CHECKOUT_FIXTURE_CREDENTIAL;
assert.ok(depsArg && releaseArg && mainArg && listen && fixturePath && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
];
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const scratch = mkdtempSync(join(tmpdir(), "pilsner-checkout-status-codec-"));
const facts = JSON.parse(readFileSync(fixturePath, "utf8"));
const statusRequest = "checkout_status_request";
const statusResponse = "checkout_status_response";
const statusUpdate = "checkout_status_update";
const refreshRequest = "checkout.refresh.request";
const refreshResponse = "checkout.refresh.response";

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

function git(...args) {
  execFileSync("/usr/bin/git", ["-C", facts.safe, ...args], { timeout: 10_000 });
}

function contains(payload, expected) {
  for (const [key, value] of Object.entries(expected)) {
    assert.deepEqual(payload[key], value, key);
  }
  assert.ok(!JSON.stringify(payload).includes(facts.private), "Status leaked the origin marker");
}

const disabled = { pushRemote: null, pullRemote: null, firstPushRemote: null };
const noTracking = { upstreamRef: null, aheadOfOrigin: null, behindOfOrigin: null };

async function runSdk(label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }) {
  const sent = new Map();
  const received = new Map();
  const updates = new Map();
  const observed = new Map();
  class Wire extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if ([statusRequest, refreshRequest].includes(frame.message?.type)) {
          sent.set(frame.message.requestId, frame);
        }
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
        const text = data.toString();
        assert.ok(!text.includes(facts.private), "Raw daemon frame leaked the origin marker");
        const frame = JSON.parse(text);
        const id = frame.message?.payload?.requestId;
        if (frame.message?.type === statusUpdate) updates.set(id, frame);
        else if (sent.has(id)) received.set(id, frame);
      });
      return socket;
    },
  });
  let subscription;
  const stopObserving = client.on(statusUpdate, ({ payload }) => observed.set(payload.requestId, payload));

  function compareStatus(parsed, delivered, raw) {
    // 0.20.1's generated validator accepts additional fields, but its
    // Zod contract projects them away. Validate the extension separately.
    assert.equal(raw.worktreeRelativeCwd, "");
    if (label === "0.20.1") {
      const { worktreeRelativeCwd, ...shared } = delivered;
      assert.equal(worktreeRelativeCwd, "");
      assert.deepEqual(parsed, shared);
    } else {
      assert.deepEqual(parsed, delivered);
    }
  }

  async function status(cwd, expected) {
    const id = randomUUID();
    const payload = await client.getCheckoutStatus(cwd, { requestId: id });
    assert.deepEqual(WSInboundMessageSchema.parse(sent.get(id)).message,
      { type: statusRequest, cwd, requestId: id });
    const frame = WSOutboundMessageSchema.parse(received.get(id)).message;
    assert.equal(frame.type, statusResponse);
    compareStatus(frame.payload, payload, received.get(id).message.payload);
    contains(payload, { cwd, requestId: id, isGit: true, error: null, ...expected });
    return payload;
  }

  try {
    await client.connect();
    subscription = client.observeEvents([statusUpdate]);
    const setup = await subscription.ready;
    assert.equal(typeof setup.subscriptionId, "string");

    await status(facts.local, {
      currentBranch: "main", hasRemote: false, remoteUrl: null, baseRef: "main",
      baseRefExact: "main", defaultBaseRef: "refs/heads/main", comparisonBaseRef: "refs/heads/main",
      baseRefBranch: { branch: "main", remote: null, isCurrent: true }, aheadBehind: null,
      upstreamState: "none", ...noTracking, ...disabled,
    });
    const safe = await status(facts.safe, {
      currentBranch: "feature/status", hasRemote: true, remoteUrl: "https://github.com/fixture/demo",
      upstreamState: "tracked", upstreamRef: "refs/remotes/origin/review", aheadOfOrigin: 1, behindOfOrigin: 1,
      baseRef: "main", baseRefExact: "main", defaultBaseRef: "refs/remotes/origin/main",
      comparisonBaseRef: "refs/remotes/origin/main", aheadBehind: { ahead: 1, behind: 0 },
      baseRefBranch: { branch: "main", remote: null, isCurrent: false }, ...disabled,
    });
    assert.equal(safe.forgeWeb.host, "github.com");
    await status(facts.publish, {
      currentBranch: "main", hasRemote: true, upstreamState: "none",
      remoteUrl: "https://github.com/fixture/demo", ...disabled,
    });
    await status(facts.stored, {
      currentBranch: "feature/stored", isPaseoOwnedWorktree: true, mainRepoRoot: facts.safe,
      baseRef: "release", baseRefExact: "refs/heads/release", defaultBaseRef: "refs/remotes/origin/main",
      comparisonBaseRef: "refs/heads/release", aheadBehind: { ahead: 1, behind: 0 },
      baseRefBranch: { branch: "release", remote: null, isCurrent: false },
    });
    const bad = await status(facts.bad, { upstreamState: "none", ...noTracking, ...disabled });
    if (bad.remoteUrl !== null) {
      const url = new URL(bad.remoteUrl);
      assert.equal(url.username, "");
      assert.equal(url.password, "");
      assert.equal(url.protocol, "https:");
    }

    git("update-ref", "-d", "refs/remotes/origin/review");
    try {
      const id = randomUUID();
      const refreshed = await client.checkoutRefresh(facts.safe, id);
      assert.deepEqual(WSInboundMessageSchema.parse(sent.get(id)).message,
        { type: refreshRequest, cwd: facts.safe, requestId: id });
      const reply = WSOutboundMessageSchema.parse(received.get(id)).message;
      assert.equal(reply.type, refreshResponse);
      assert.deepEqual(reply.payload, refreshed);
      contains(refreshed, { cwd: facts.safe, requestId: id, success: true, error: null });

      const deadline = Date.now() + 10_000;
      while ((!updates.has(id) || !observed.has(id)) && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      assert.ok(updates.has(id) && observed.has(id), "Missing refresh status update through the subscription");
      const update = WSOutboundMessageSchema.parse(updates.get(id)).message;
      assert.equal(update.type, statusUpdate);
      compareStatus(update.payload, observed.get(id), updates.get(id).message.payload);
      const gone = {
        cwd: facts.safe, upstreamState: "gone", ...noTracking, ...disabled,
        hasRemote: true, remoteUrl: safe.remoteUrl, forgeWeb: safe.forgeWeb,
        comparisonBaseRef: "refs/remotes/origin/main", aheadBehind: { ahead: 1, behind: 0 },
      };
      contains(update.payload, { requestId: id, ...gone });
      await status(facts.safe, gone);
    } finally {
      git("update-ref", "refs/remotes/origin/review", facts.tip);
    }
    console.log("PASS: " + label + " SDK checked local, tracked and stored status, and a gone-upstream refresh");
  } finally {
    stopObserving();
    await subscription?.release();
    await client.close();
  }
}

try {
  symlinkSync(deps, join(scratch, "node_modules"), "dir");
  for (const pin of pins) await runSdk(pin[0], await loadPin(pin));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
