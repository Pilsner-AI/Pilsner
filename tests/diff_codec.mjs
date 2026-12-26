#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [binaryArg, depsArg, releaseArg, mainArg, ...flags] = process.argv.slice(2);
assert.ok(binaryArg && depsArg && releaseArg && mainArg &&
  flags.every((flag) => ["--require-modern", "--require-history", "--require-stash", "--require-branches", "--require-base"].includes(flag)),
  "Usage: tests/diff_codec.mjs PILSNER WORKSPACE_WITH_NODE_MODULES PASEO_0_20_1 PASEO_MAIN_PIN [--require-modern] [--require-history] [--require-stash] [--require-branches] [--require-base]");
const requireModern = flags.includes("--require-modern");
const requireHistory = flags.includes("--require-history");
const requireStash = flags.includes("--require-stash");
const requireBranches = flags.includes("--require-branches");
const requireBase = flags.includes("--require-base");
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
];
const binary = resolve(binaryArg);
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const fixture = mkdtempSync(join(tmpdir(), "pilsner-diff-codec-"));
symlinkSync(deps, join(fixture, "node_modules"), "dir");
const home = join(fixture, "home");
const cwd = join(fixture, "Fixture checkout");
const plain = join(fixture, "Not a checkout");
const historyCwd = join(fixture, "History checkout");
const endpoint = join(home, "runtime/endpoint.json");
const env = { HOME: home, TMPDIR: fixture, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", TOKIO_WORKER_THREADS: "2" };
const file = "note.txt";
const empty = "empty.txt";
const opaque = "opaque.bin";
let daemon;
let stopped;

function exec(program, args, timeout = 20_000) {
  return execFileSync(program, args, { env, cwd, encoding: "utf8", timeout }).trim();
}
const git = (...args) => exec("git", args);
const cli = (...args) => exec(binary, ["--home", home, "--json", ...args]);
const edit = (text) => {
  const next = join(fixture, "next-note");
  writeFileSync(next, text + "\n");
  renameSync(next, join(cwd, file));
};

function makeHistory() {
  mkdirSync(historyCwd, { mode: 0o700 });
  const run = (...args) => git("-C", historyCwd, ...args);
  const sha = () => run("rev-parse", "HEAD");
  const commit = (path, text, subject) => {
    writeFileSync(join(historyCwd, path), text + "\n");
    run("add", "--", path);
    run("commit", "-qm", subject);
    return sha();
  };
  run("init", "-q", "-b", "main");
  run("config", "user.email", "fixture@example.invalid");
  run("config", "user.name", "Fixture");
  const base = commit("base.txt", "base", "Base");
  run("switch", "-qc", "feature");
  const pushed = commit("before.txt", "renamed contents", "Pushed");
  run("update-ref", "refs/remotes/origin/feature", pushed);
  run("switch", "-qc", "side");
  const side = commit("side note.txt", "from second parent", "Side");
  run("switch", "-q", "feature");
  run("mv", "--", "before.txt", "after.txt");
  run("commit", "-qm", "Rename");
  const renamed = sha();
  run("merge", "-q", "--no-ff", "side", "-m", "Merge");
  return { base, pushed, side, renamed, merge: sha() };
}

async function checkHistory(client, history, sent, incoming, features) {
  assert.equal(features?.commitsList, true, "Daemon did not advertise commit history");
  assert.equal(features?.commitBaseClassification, true, "Daemon did not advertise commit classification");
  const { baseRef, commits } = await client.listCheckoutCommits(historyCwd);
  assert.equal(baseRef, "main");
  assert.equal(commits[0]?.sha, history.merge);
  const bySha = new Map(commits.map((commit) => [commit.sha, commit]));
  const classification = (sha) => {
    const row = bySha.get(sha);
    return [row?.isOnBase, row?.isOnRemote];
  };
  assert.deepEqual(classification(history.base), [true, true]);
  assert.deepEqual(classification(history.pushed), [false, true]);
  for (const local of [history.side, history.renamed, history.merge])
    assert.deepEqual(classification(local), [false, false]);
  assert.deepEqual(bySha.get(history.renamed).files,
    [{ path: "after.txt", additions: 0, deletions: 0, status: "renamed" }]);
  const path = "side note.txt";
  assert.deepEqual(bySha.get(history.merge).files, [{ path, additions: 1, deletions: 0, status: "added" }]);
  const { file: committed } = await client.getCommitFileDiff(historyCwd, history.merge, path);
  assert.deepEqual([committed?.path, committed?.isNew, committed?.additions, committed?.deletions],
    [path, true, 1, 0]);
  assert.deepEqual(committed.hunks.flatMap(({ lines }) => lines.map(({ type, content }) => [type, content])),
    [["header", "@@ -0,0 +1 @@"], ["add", "from second parent"]]);
  for (const method of ["checkout.commits.list", "checkout.commits.file_diff"]) {
    const request = sent.find(({ type }) => type === method + ".request");
    assert.ok(request, "Missing SDK request for " + method);
    const reply = incoming.find(({ type, payload }) =>
      type === method + ".response" && payload.requestId === request.requestId);
    assert.equal(reply?.payload.cwd, historyCwd, "Missing correlated response for " + method);
  }
}

async function checkStash(label, client, sent, incoming) {
  const root = join(fixture, label + " stash checkout");
  mkdirSync(root, { mode: 0o700 });
  const run = (...args) => git("-C", root, ...args);
  const tracked = join(root, "tracked.txt");
  const untracked = join(root, "untracked.bin");
  const original = "original\n";
  const older = "older work\n";
  const bytes = Buffer.from([0, 255, 42]);
  run("init", "-q", "-b", "main");
  run("config", "user.email", "fixture@example.invalid");
  run("config", "user.name", "Fixture");
  writeFileSync(tracked, original);
  run("add", "--", "tracked.txt");
  run("commit", "-qm", "Fixture");
  const head = run("rev-parse", "HEAD");
  cli("workspace", "create", root);

  const list = async (options) => {
    const reply = await client.stashList(root, options);
    assert.equal(reply.error, null);
    return reply.entries;
  };
  const save = async (branch) => {
    const reply = await client.stashSave(root, { branch });
    assert.equal(reply.error, null);
    assert.equal(reply.success, true);
    assert.equal(run("status", "--porcelain"), "");
  };
  assert.deepEqual(await list({ paseoOnly: true }), []);
  writeFileSync(tracked, older);
  writeFileSync(untracked, bytes);
  await save("feature/older");
  assert.equal(readFileSync(tracked, "utf8"), original);
  assert.ok(!existsSync(untracked));
  writeFileSync(tracked, "manual work\n");
  run("stash", "push", "--quiet", "-m", "Manual fixture");
  writeFileSync(tracked, "newer work\n");
  await save("feature/newer");

  const shape = (entries) => entries.map(({ index, branch, isPaseo }) => [index, branch, isPaseo]);
  const filtered = await list({ paseoOnly: true });
  assert.deepEqual(shape(filtered), [[0, "feature/newer", true], [2, "feature/older", true]]);
  const all = await list({ paseoOnly: false });
  assert.deepEqual(shape(all), [[0, "feature/newer", true], [1, null, false], [2, "feature/older", true]]);
  assert.match(all[1].message, /Manual fixture$/);
  const hashes = () => run("stash", "list", "--format=%H").split("\n");
  const before = hashes();
  const invalid = await client.stashPop(root, 17);
  assert.equal(invalid.success, false);
  assert.equal(invalid.error?.code, "NOT_ALLOWED");
  assert.deepEqual(hashes(), before);

  const pop = await client.stashPop(root, filtered[1].index);
  assert.equal(pop.error, null);
  assert.equal(pop.success, true);
  assert.equal(readFileSync(tracked, "utf8"), older);
  assert.deepEqual(readFileSync(untracked), bytes);
  assert.deepEqual(hashes(), before.slice(0, 2));
  assert.equal(run("rev-parse", "HEAD"), head);
  for (const method of ["stash_list", "stash_save", "stash_pop"]) {
    const requests = sent.filter(({ type, cwd }) => type === method + "_request" && cwd === root);
    assert.ok(requests.length, "Missing SDK request for " + method);
    for (const request of requests) {
      const reply = incoming.find(({ type, payload }) =>
        type === method + "_response" && payload.requestId === request.requestId);
      assert.equal(reply?.payload.cwd, root, "Missing correlated response for " + method);
    }
  }
}

async function checkBranches(label, client, sent, incoming, features) {
  assert.equal(features?.checkoutRefresh, true, "Daemon did not advertise checkout refresh");
  const root = join(fixture, label + " branch checkout");
  const other = join(fixture, label + " unregistered branch checkout");
  for (const path of [root, other]) {
    mkdirSync(path, { mode: 0o700 });
    const gitAt = (...args) => git("-C", path, ...args);
    gitAt("init", "-q", "-b", "main");
    gitAt("config", "user.email", "fixture@example.invalid");
    gitAt("config", "user.name", "Fixture");
    writeFileSync(join(path, file), "original\n");
    gitAt("add", "--", file);
    gitAt("commit", "-qm", "Fixture");
  }
  cli("workspace", "create", root);
  const tracked = join(root, file);
  const untracked = join(root, "scratch.txt");
  const run = (...args) => git("-C", root, ...args);
  const head = run("rev-parse", "HEAD");
  writeFileSync(tracked, "staged edit\n");
  run("add", "--", file);
  writeFileSync(tracked, "unstaged edit\n");
  writeFileSync(untracked, "untracked edit\n");
  const status = run("status", "--porcelain");
  const rename = (cwd, branch) => client.renameBranch({ cwd, branch });
  const next = "feature/renamed";
  const renamed = await rename(root, next);
  assert.deepEqual([renamed.success, renamed.currentBranch, renamed.error], [true, next, null]);
  assert.equal((await client.getCheckoutStatus(root)).currentBranch, next);
  assert.equal(run("branch", "--show-current"), next);
  for (const failure of [
    await rename(root, "invalid branch name"),
    await rename(other, "should-not-rename"),
    await client.checkoutRefresh(other),
  ]) {
    assert.equal(failure.success, false);
    assert.ok(failure.error?.code && failure.error.message);
  }
  assert.equal(git("-C", other, "branch", "--show-current"), "main");
  assert.equal(run("branch", "--show-current"), next);
  assert.equal(run("rev-parse", "HEAD"), head);
  assert.equal(run("status", "--porcelain"), status);
  assert.equal(run("show", ":" + file), "staged edit");
  assert.equal(readFileSync(tracked, "utf8"), "unstaged edit\n");
  assert.equal(readFileSync(untracked, "utf8"), "untracked edit\n");

  const observation = client.observeCheckoutDiff(root, { mode: "uncommitted" });
  try {
    const initial = await observation.ready;
    assert.equal(initial.error, null);
    const marker = "observable refreshed edit";
    const replacement = join(fixture, label + " refresh edit");
    writeFileSync(replacement, marker + "\n");
    renameSync(replacement, tracked);
    const refreshed = await client.checkoutRefresh(root);
    assert.deepEqual([refreshed.success, refreshed.error], [true, null]);
    await waitFor("updated diff following checkout refresh", () => incoming.some(({ type, payload }) =>
      type === "checkout_diff_update" && payload.subscriptionId === initial.subscriptionId &&
      payload.files.some(({ hunks }) => hunks.some(({ lines }) => lines.some(({ type, content }) =>
        type === "add" && content === marker)))));
  } finally {
    await observation.release();
  }
  for (const method of ["checkout.rename_branch", "checkout.refresh"]) {
    const requests = sent.filter(({ type, cwd }) => type === method + ".request" && [root, other].includes(cwd));
    assert.ok(requests.length, "Missing SDK request for " + method);
    for (const { requestId, cwd } of requests) {
      const reply = incoming.find(({ type, payload }) => type === method + ".response" && payload.requestId === requestId);
      assert.equal(reply?.payload.cwd, cwd, "Missing correlated response for " + method);
    }
  }
}

async function checkBase(label, client, sent, incoming, features) {
  assert.equal(features?.workspaceBaseBranch, true, "Daemon did not advertise workspace base branches");
  const root = join(fixture, label + " base repository");
  mkdirSync(root, { mode: 0o700 });
  const run = (...args) => git("-C", root, ...args);
  const commit = (path, name) => {
    const at = (...args) => git("-C", path, ...args);
    writeFileSync(join(path, name + ".txt"), name + "\n");
    at("add", "--", name + ".txt");
    at("commit", "-qm", name);
    return at("rev-parse", "HEAD");
  };
  run("init", "-q", "-b", "main");
  run("config", "user.email", "fixture@example.invalid");
  run("config", "user.name", "Fixture");
  const main = commit(root, "main");
  run("switch", "-qc", "release");
  const release = commit(root, "release");
  run("switch", "-q", "main");
  const local = JSON.parse(cli("workspace", "create", root));
  const { projectId } = JSON.parse(cli("workspace", "inspect", local.id));
  const branch = "feature/review";
  const oldBase = "refs/heads/main";
  const newBase = "refs/heads/release";
  const managed = JSON.parse(exec(binary, ["--home", home, "--json", "workspace", "create",
    "--isolation", "worktree", "--project", projectId, "--new-branch", branch,
    "--worktree-slug", "base-" + label.replaceAll(".", "-"), "--base", oldBase], 60_000));
  assert.equal(managed.isolation, "worktree");
  const inside = relative(home, managed.cwd);
  assert.ok(inside && !inside.startsWith("..") && join(home, inside) === managed.cwd);
  const worktree = (...args) => git("-C", managed.cwd, ...args);
  worktree("merge", "-q", "--ff-only", "release");
  const feature = commit(managed.cwd, "feature");

  const classify = async (baseRef, releaseOnBase) => {
    const status = await client.getCheckoutStatus(managed.cwd);
    assert.deepEqual([status.error, status.currentBranch, status.baseRefExact], [null, branch, baseRef]);
    const history = await client.listCheckoutCommits(managed.cwd);
    assert.equal(history.baseRef, baseRef);
    assert.deepEqual(history.commits.map(({ sha, isOnBase }) => [sha, isOnBase]),
      [[feature, false], [release, releaseOnBase], [main, true]]);
  };
  const set = async (workspaceId, baseRef, accepted) => {
    const requestId = randomUUID();
    const result = client.setWorkspaceBaseBranch({ workspaceId, baseRef, requestId });
    if (accepted) assert.deepEqual(await result, { baseRef });
    else await assert.rejects(result);
    assert.ok(sent.some(({ type, requestId: id }) => type === "workspace.base_branch.set.request" && id === requestId));
    const reply = incoming.find(({ type, payload }) => type === "workspace.base_branch.set.response" &&
      payload.requestId === requestId)?.payload;
    assert.deepEqual([reply?.workspaceId, reply?.accepted, reply?.baseRef],
      [workspaceId, accepted, accepted ? baseRef : null]);
    if (accepted) assert.equal(reply.error, null);
    else assert.ok(typeof reply.error === "string" && reply.error.trim());
  };
  await classify(oldBase, false);
  await set(local.id, newBase, false);
  await set(managed.workspaceId, newBase, true);
  await classify(newBase, true);
  await set(managed.workspaceId, "refs/heads/missing", false);
  await set(managed.workspaceId, "HEAD~1", false);
  await classify(newBase, true);
  assert.equal(worktree("branch", "--show-current"), branch);
  assert.equal(worktree("rev-parse", "HEAD"), feature);
  assert.equal(worktree("status", "--porcelain"), "");
  assert.equal(run("branch", "--show-current"), "main");
  assert.equal(run("rev-parse", "HEAD"), main);
}

async function waitFor(label, read, timeout = 10_000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const result = read();
    if (result) return result;
    await delay(25);
  }
  throw new Error("Timed out waiting for " + label);
}

async function loadPin([label, sha, repo]) {
  const packages = ["client", "protocol", "relay"].map((name) => "packages/" + name);
  assert.equal(git("-C", repo, "rev-parse", "HEAD"), sha);
  assert.equal(git("-C", repo, "status", "--porcelain", "--untracked-files=all", "--", ...packages), "");
  const entry = (...path) => join(repo, "packages", ...path);
  // The pinned clients need generated validators. Stage the generator and its writable dependency.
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
        join(protocol, "src/binary-frames/diff.ts")].map((source) => "export * from " + JSON.stringify(source)).join("\n"),
    },
    outfile, bundle: true, platform: "node", format: "esm", nodePaths: [deps],
    banner: { js: "import { createRequire as bundleRequire } from 'node:module'; const require = bundleRequire(import.meta.url);" },
    plugins: [{
      name: "pinned-workspace-imports",
      setup(builder) {
        builder.onResolve({ filter: /^@getpaseo\/(protocol|relay)(\/|$)/ }, ({ path }) => {
          const [, name, ...subpath] = path.split("/");
          const source = join(name === "protocol" ? protocol : entry(name), "src", ...subpath);
          const target = source + ".ts";
          return { path: existsSync(target) ? target : join(source, "index.ts") };
        });
      },
    }],
  });
  return import(pathToFileURL(outfile));
}

async function checkPin(pin, codec, listen, credential, headSha, history) {
  const [label] = pin;
  const { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema, decodeDiffFrame, DiffOpcode } = codec;
  const shas = { baseSha: headSha, headSha, mergeBaseSha: "" };
  const compare = { mode: "uncommitted" };
  const modernCompare = { cwd, base: { kind: "rev", rev: "HEAD" }, head: { kind: "worktree" }, highlight: false };
  const compared = (files, marker) => {
    const tracked = files.find(({ path }) => path === file);
    assert.ok(tracked, "Tracked edit missing");
    assert.deepEqual([tracked.additions, tracked.deletions], [1, 1]);
    assert.ok(tracked.hunks.flatMap(({ lines }) => lines)
      .some(({ type, content }) => type === "add" && content === marker));
    const added = files.find(({ path }) => path === empty);
    assert.ok(added?.isNew);
    assert.deepEqual(added.hunks, []);
    assert.equal(files.find(({ path }) => path === opaque)?.status, "binary");
  };

  async function connect(owned) {
    const incoming = [];
    const sent = [];
    const issues = [];
    let socket;
    function validate(schema, data) {
      const result = schema.safeParse(data);
      if (!result.success) issues.push((data.message?.type ?? data.type) + ": " +
        result.error.issues.map(({ path, code }) => code + " at " + path.join(".")).join(", "));
    }
    class Wire extends WebSocket {
      send(data, ...args) {
        if (typeof data === "string") {
          const frame = JSON.parse(data);
          validate(WSInboundMessageSchema, frame);
          if (frame.type === "session") sent.push(frame.message);
        }
        return super.send(data, ...args);
      }
    }
    const client = new DaemonClient({
      url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
      localCredential: () => credential, capabilities: owned ? undefined : { owned_subscriptions: false },
      reconnect: { enabled: false }, livenessHeartbeat: false,
      logger: { debug() {}, info() {}, warn() {}, error() {} },
      webSocketFactory: (url) => {
        socket = new Wire(url, { handshakeTimeout: 5000 });
        socket.on("message", (raw, binaryFrame) => {
          if (binaryFrame) {
            const bytes = new Uint8Array(raw);
            if (Object.values(DiffOpcode).includes(bytes[0])) {
              try { incoming.push(decodeDiffFrame(bytes)); }
              catch { issues.push("Undecodable diff frame"); }
            }
            return;
          }
          const frame = JSON.parse(raw.toString());
          if (frame.type === "session" && /diff|checkout_status|^checkout\.(commits\.|rename_branch\.|refresh\.)|^workspace\.base_branch\.|^stash_|^status$|^subscription\.release/.test(frame.message.type)) {
            validate(WSOutboundMessageSchema, frame);
            incoming.push(frame.message);
          }
        });
        return socket;
      },
    });
    try {
      await client.connect();
      return { client, get socket() { return socket; }, incoming, sent,
        verify: () => assert.deepEqual(issues, [], label + " validator failures") };
    } catch (error) {
      socket?.terminate();
      throw error;
    }
  }

  edit("first edit");
  const legacy = await connect(false);
  try {
    const { client, sent, incoming } = legacy;
    const status = await client.getCheckoutStatus(cwd);
    assert.deepEqual([status.cwd, status.repoRoot, status.currentBranch, status.isGit, status.isDirty],
      [cwd, cwd, "main", true, true]);
    const notGit = await client.getCheckoutStatus(plain);
    assert.deepEqual([notGit.cwd, notGit.repoRoot, notGit.isGit, notGit.isDirty], [plain, null, false, null]);
    const observation = client.observeCheckoutDiff(cwd, compare);
    const initial = await observation.ready;
    assert.equal(initial.error, null);
    compared(initial.files, "first edit");
    edit("legacy update");
    const pushed = await waitFor("legacy update", () => incoming.find(({ type, payload }) =>
      type === "checkout_diff_update" && payload.subscriptionId === initial.subscriptionId));
    compared(pushed.payload.files, "legacy update");
    await observation.release();
    assert.ok(sent.some(({ type, subscriptionId }) =>
      type === "unsubscribe_checkout_diff_request" && subscriptionId === initial.subscriptionId));
    const control = client.observeCheckoutDiff(cwd, compare);
    const active = await control.ready;
    edit("after legacy release");
    const live = await waitFor("other legacy watcher update", () => incoming.find(({ type, payload }) =>
      type === "checkout_diff_update" && payload.subscriptionId === active.subscriptionId));
    compared(live.payload.files, "after legacy release");
    assert.equal(incoming.filter(({ type, payload }) =>
      type === "checkout_diff_update" && payload.subscriptionId === initial.subscriptionId).length, 1);
    await control.release();
    for (const type of ["checkout_status_request", "subscribe_checkout_diff_request"])
      assert.ok(sent.some((frame) => frame.type === type), "Missing client frame " + type);
    legacy.verify();
  } finally {
    await legacy.client.close();
  }

  const modern = await connect(true);
  try {
    const { client, incoming, sent, socket } = modern;
    const diff = await client.getCheckoutDiff(cwd, compare);
    assert.equal(diff.error, null);
    assert.equal(diff.diffTooLarge, false);
    compared(diff.files, "after legacy release");
    assert.equal((await client.getCheckoutDiff(plain, compare)).error?.code, "NOT_GIT_REPO");
    assert.ok(sent.some(({ type }) => type === "checkout.diff.get.request"));
    const serverInfo = incoming.find(({ type, payload }) => type === "status" && payload.status === "server_info");
    if (!serverInfo?.payload.features?.diffSubscription) {
      assert.ok(!requireModern, "Daemon did not advertise modern diffs");
      // The bridge predates its advertised feature. Exercise it with the pinned SDK's real stream router.
      client.diffStreams.connected(true);
      console.log(label + ": modern stream selected explicitly; daemon did not advertise it");
    }
    const observation = client.observeDiff(modernCompare);
    const states = [];
    observation.subscribe({ snapshot: (state) => states.push(state), update: () => {} });
    const settled = () => states.findLast(({ phase }) => phase !== "loading");
    const initial = await waitFor("modern snapshot", settled);
    assert.equal(initial.phase, "ready", JSON.stringify(initial.error));
    assert.deepEqual(initial.resolved, shas);
    assert.equal(initial.diffTooLarge, false);
    compared(initial.files, "after legacy release");
    const ack = incoming.find(({ type }) => type === "diff.subscribe.response").payload;
    assert.equal(ack.error, null);
    assert.equal(ack.subscriptionId, initial.subscriptionId);
    const frames = incoming.filter(({ slot }) => slot === ack.slot);
    assert.equal(frames[0].opcode, DiffOpcode.Begin);
    assert.equal(frames.at(-1).opcode, DiffOpcode.End);
    const bodies = frames.filter(({ opcode }) => opcode === DiffOpcode.Bodies).flatMap(({ files }) => files);
    assert.deepEqual(bodies.find(({ path }) => path === empty)?.hunks, []);
    edit("modern update");
    const pushed = await waitFor("modern update", () => settled()?.revision > initial.revision && settled());
    assert.equal(pushed.phase, "ready");
    compared(pushed.files, "modern update");
    await observation.release();
    assert.ok(sent.some(({ type, subscriptionId }) =>
      type === "subscription.release.request" && subscriptionId === ack.subscriptionId));
    const control = client.observeDiff(modernCompare);
    const active = await waitFor("other modern watcher's slot", () => incoming.findLast(({ type, payload }) =>
      type === "diff.subscribe.response" && payload.subscriptionId !== ack.subscriptionId));
    assert.equal(active.payload.slot, ack.slot, "Released binary slot was not reused");
    const explicit = { type: "diff.unsubscribe.request", subscriptionId: active.payload.subscriptionId };
    socket.send(JSON.stringify({ type: "session", message: explicit }));
    const barrier = client.observeDiff(modernCompare);
    const reuse = await waitFor("explicitly released slot", () => incoming.findLast(({ type, payload }) =>
      type === "diff.subscribe.response" && ![ack.subscriptionId, active.payload.subscriptionId].includes(payload.subscriptionId)));
    assert.equal(reuse.payload.slot, ack.slot);
    await control.release();
    await barrier.release();
    assert.ok(sent.some(({ type }) => type === "diff.subscribe.request"));
    const invalid = await client.readDiff({ ...modernCompare, base: { kind: "rev", rev: "absent" } });
    assert.deepEqual([invalid.phase, invalid.error?.code], ["error", "REF_NOT_FOUND"]);
    if (history) await checkHistory(client, history, sent, incoming, serverInfo?.payload.features);
    if (requireStash) await checkStash(label, client, sent, incoming);
    if (requireBranches) await checkBranches(label, client, sent, incoming, serverInfo?.payload.features);
    if (requireBase) await checkBase(label, client, sent, incoming, serverInfo?.payload.features);
    modern.verify();
  } finally {
    await modern.client.close();
  }
  console.log("PASS: " + label + " SDK checkout status, JSON diff and binary diff lifecycle");
  if (history) console.log("PASS: " + label + " SDK commit classification, rename and first-parent file diff");
  if (requireStash) console.log("PASS: " + label + " SDK stash list, save and indexed pop");
  if (requireBranches) console.log("PASS: " + label + " SDK branch rename and checkout refresh");
  if (requireBase) console.log("PASS: " + label + " SDK managed base branch and commit reclassification");
}

try {
  for (const path of [home, cwd, plain]) mkdirSync(path, { mode: 0o700 });
  git("init", "-q", "-b", "main");
  git("config", "user.email", "fixture@example.invalid");
  git("config", "user.name", "Fixture");
  edit("original");
  git("add", "--", file);
  git("commit", "-qm", "Fixture");
  const headSha = git("rev-parse", "HEAD");
  const history = requireHistory ? makeHistory() : null;
  writeFileSync(join(cwd, empty), "");
  writeFileSync(join(cwd, opaque), Buffer.from([0, 255]));
  const providers = Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
    .map((name) => [name, { disabled: true }]));
  writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0", providers }), { mode: 0o600 });
  daemon = spawn(binary, ["--home", home, "daemon", "run"], { env, cwd, stdio: "ignore" });
  stopped = new Promise((resolve) => {
    daemon.once("exit", resolve);
    daemon.once("error", () => resolve(-1));
  });
  await waitFor("fixture daemon endpoint", () => {
    assert.ok(daemon.pid && daemon.exitCode === null, "Fixture daemon exited");
    return existsSync(endpoint);
  }, 120_000);
  const { listen, pid } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.equal(pid, daemon.pid);
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  cli("workspace", "create", cwd);
  cli("workspace", "create", plain);
  if (history) cli("workspace", "create", historyCwd);
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  for (const pin of pins) await checkPin(pin, await loadPin(pin), listen, credential, headSha, history);
} finally {
  if (daemon?.pid && daemon.exitCode === null && daemon.signalCode === null) {
    daemon.kill("SIGTERM");
    const forced = setTimeout(() => daemon.kill("SIGKILL"), 5000);
    await stopped;
    clearTimeout(forced);
  }
  rmSync(fixture, { recursive: true, force: true });
}
