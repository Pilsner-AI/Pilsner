#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

const [binaryArg, depsArg, releaseArg, mainArg, fixtureArg, ...extra] = process.argv.slice(2);
assert.ok(binaryArg && depsArg && releaseArg && mainArg && !extra.length,
  "Usage: tests/forge_codec.mjs PILSNER WORKSPACE_WITH_NODE_MODULES PASEO_0_20_1 PASEO_MAIN_PIN [FORGE_READ_JOURNEY|--disabled-only]");
const pins = [
  ["0.20.1", "ccec0727196aa4790a681349656ac01bdd51100e", resolve(releaseArg)],
  ["main", "78ce8ef31e010c3aaa8045b946b644d2a57e6db1", resolve(mainArg)],
];
const binary = resolve(binaryArg);
const deps = resolve(depsArg, "node_modules");
const require = createRequire(resolve(depsArg, "package.json"));
const { build } = require("esbuild");
const { WebSocket } = require("ws");
const fixture = mkdtempSync(join(tmpdir(), "pilsner-forge-codec-"));
const cwd = join(fixture, "Forge checkout");
const gh = join(fixture, "fixture-gh");
const audit = join(fixture, "gh-audit");
const env = { HOME: join(fixture, "git-home"), TMPDIR: fixture, PATH: "/usr/bin:/bin", LANG: "C.UTF-8",
  GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1", TOKIO_WORKER_THREADS: "2" };
const git = (...args) => execFileSync("/usr/bin/git", args, { env, cwd, encoding: "utf8", timeout: 10_000 }).trim();
const owner = "fixture";
const name = "demo";
const number = 9;
const check = 55;
const calls = [
  ["checkout_pr_status_request", (client, id) => client.checkoutPrStatus(cwd, id)],
  ["pull_request_timeline_request", (client, id, repoOwner) => client.pullRequestTimeline(
    { cwd, prNumber: number, repoOwner, repoName: name }, id)],
  ["forge.search.request", (client, id) => client.searchForge({ cwd, query: "fixture", limit: 8 }, id)],
  ["github_search_request", (client, id) => client.searchGitHub({ cwd, query: "fixture", limit: 8 }, id)],
  ["checkout.forge.get_check_details.request", (client, id, repoOwner) => client.checkoutForgeGetCheckDetails(
    { cwd, repoOwner, repoName: name, checkRunId: check }, id)],
  ["checkout.github.get_check_details.request", (client, id, repoOwner) => client.checkoutGithubGetCheckDetails(
    { cwd, repoOwner, repoName: name, checkRunId: check }, id)],
];

async function loadPin([label, sha, repo]) {
  const packages = ["client", "protocol", "relay"].map((name) => "packages/" + name);
  assert.equal(git("-C", repo, "rev-parse", "HEAD"), sha);
  assert.equal(git("-C", repo, "status", "--porcelain", "--untracked-files=all", "--", ...packages), "");
  const pkg = (...path) => join(repo, "packages", ...path);
  const protocol = join(fixture, label + "-protocol");
  // The generator patches its dependency, so stage both before running it.
  cpSync(pkg("protocol"), protocol, { recursive: true,
    filter: (path) => !/\/(?:dist|node_modules)(?:\/|$)/.test(path) });
  mkdirSync(join(protocol, "node_modules"));
  cpSync(join(deps, "zod-aot"), join(protocol, "node_modules/zod-aot"), { recursive: true, dereference: true });
  execFileSync(process.execPath, [join(protocol, "scripts/generate-validation-aot.mjs")], { cwd: protocol, timeout: 60_000 });
  const outfile = join(fixture, label + ".mjs");
  await build({
    stdin: {
      resolveDir: repo,
      contents: [pkg("client/src/daemon-client.ts"), join(protocol, "src/messages.ts")]
        .map((source) => "export * from " + JSON.stringify(source)).join("\n"),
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
  return [label, await import(pathToFileURL(outfile))];
}

async function runSdk([label, codec], listen, credential, enabled) {
  const { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema } = codec;
  const sent = new Map();
  const received = new Map();
  const issues = [];
  const validate = (schema, frame) => {
    const result = schema.safeParse(frame);
    if (!result.success) issues.push((frame.message?.type ?? frame.type) + ": " + result.error.issues
      .map(({ code, path }) => code + " at " + path.join(".")).join(", "));
  };
  class Wire extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.type === "session" && calls.some(([kind]) => kind === frame.message.type)) {
          validate(WSInboundMessageSchema, frame);
          sent.set(frame.message.requestId, frame.message.type);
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
        const frame = JSON.parse(data.toString());
        const reply = frame.message;
        if (sent.has(reply?.payload?.requestId)) {
          validate(WSOutboundMessageSchema, frame);
          received.set(reply.payload.requestId, reply.type);
        }
      });
      return socket;
    },
  });
  async function call([kind, invoke], repoOwner = owner) {
    const id = randomUUID();
    const payload = await invoke(client, id, repoOwner);
    assert.ok(!JSON.stringify(payload).includes("forge-fixture-private-marker"), "Private data in forge reply");
    assert.equal(sent.get(id), kind);
    assert.equal(received.get(id), kind.replace(/request$/, "response"));
    assert.deepEqual(issues, [], label + " rejected a forge wire frame");
    return payload;
  }
  try {
    await client.connect();
    const [status, timeline, modernSearch, legacySearch, modernCheck, legacyCheck] = await Promise.all(calls.map((entry) => call(entry)));
    assert.deepEqual([status.cwd, status.error, status.githubFeaturesEnabled, status.authState],
      [cwd, null, enabled, enabled ? "authenticated" : "no_remote"]);
    assert.deepEqual([timeline.cwd, timeline.prNumber], [cwd, number]);
    assert.equal(legacySearch.featuresEnabled, enabled);
    for (const result of [modernSearch, legacySearch]) assert.equal(result.error, null);
    if (enabled) {
      assert.equal(status.forge, "github");
      assert.equal(status.status?.number, number);
      assert.equal(timeline.error, null);
      assert.deepEqual(timeline.items.map(({ kind, id }) => [kind, id]), [["comment", "12"], ["review", "13"]]);
      for (const [result, pr] of [[modernSearch, "change_request"], [legacySearch, "pr"]]) {
        assert.deepEqual(result.items.map(({ kind, number }) => [kind, number]).sort(), [[pr, 9], ["issue", 4]].sort());
      }
      for (const result of [modernCheck, legacyCheck]) {
        assert.deepEqual([result.success, result.error, result.details?.checkRunId], [true, null, check]);
        assert.equal(result.details.annotations[0]?.message, "Fixture annotation");
      }
      const wrongTimeline = await call(calls[1], "different-owner");
      assert.deepEqual([wrongTimeline.items, wrongTimeline.error?.kind], [[], "forbidden"]);
      for (const method of calls.slice(4)) {
        const refused = await call(method, "different-owner");
        assert.deepEqual([refused.success, refused.details], [false, null]);
        assert.ok(refused.error?.code);
      }
    } else {
      assert.equal(status.status, null);
      assert.deepEqual([timeline.items, timeline.error?.kind], [[], "forbidden"]);
      assert.deepEqual([modernSearch.items, legacySearch.items], [[], []]);
      for (const result of [modernCheck, legacyCheck]) {
        assert.deepEqual([result.success, result.details, result.error?.code], [false, null, "NOT_ALLOWED"]);
      }
    }
    console.log("PASS: " + label + " SDK six forge routes (" + (enabled ? "matched and wrong repository" : "network disabled") + ")");
  } finally {
    await client.close();
  }
}

async function runDaemon(codecs, enabled) {
  const home = join(fixture, enabled ? "controlled-home" : "disabled-home");
  mkdirSync(home, { mode: 0o700 });
  const configuration = {
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"]
      .map((name) => [name, { disabled: true }])),
    forge: { allowNetwork: enabled, git: "/usr/bin/git", ...(existsSync(gh) ? { gh } : {}),
      env: { ...env, HOME: home, FORGE_FIXTURE_AUDIT: audit } },
  };
  writeFileSync(join(home, "config.json"), JSON.stringify(configuration), { mode: 0o600 });
  const procEnv = { ...env, HOME: home };
  const daemon = spawn(binary, ["--home", home, "daemon", "run"], { env: procEnv, cwd, stdio: "ignore" });
  const stopped = new Promise((resolve) => {
    daemon.once("exit", resolve);
    daemon.once("error", resolve);
  });
  try {
    const endpoint = join(home, "runtime/endpoint.json");
    const deadline = Date.now() + 120_000;
    while (!existsSync(endpoint) && daemon.pid && daemon.exitCode === null && Date.now() < deadline) await delay(25);
    assert.ok(existsSync(endpoint), "Fixture daemon did not publish its endpoint");
    const { listen, pid } = JSON.parse(readFileSync(endpoint, "utf8"));
    assert.equal(pid, daemon.pid);
    assert.match(listen, /^127\.0\.0\.1:\d+$/);
    execFileSync(binary, ["--home", home, "--json", "workspace", "create", cwd], { env: procEnv, cwd, timeout: 20_000 });
    const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
    for (const codec of codecs) await runSdk(codec, listen, credential, enabled);
  } finally {
    if (daemon.pid && daemon.exitCode === null && daemon.signalCode === null) {
      daemon.kill("SIGTERM");
      const forced = setTimeout(() => daemon.kill("SIGKILL"), 5000);
      await stopped;
      clearTimeout(forced);
    }
  }
}

try {
  symlinkSync(deps, join(fixture, "node_modules"), "dir");
  mkdirSync(env.HOME, { mode: 0o700 });
  mkdirSync(cwd, { mode: 0o700 });
  git("init", "-q", "-b", "topic");
  git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "Fixture");
  git("remote", "add", "origin", "https://github.com/" + owner + "/" + name + ".git");
  if (fixtureArg !== "--disabled-only") {
    const helper = fixtureArg ? resolve(fixtureArg) : fileURLToPath(new URL("./forge_read_journey.py", import.meta.url));
    // Use the same synthetic executable as the raw wire journey.
    execFileSync("/usr/bin/python3", ["-B", "-c",
      "import runpy, sys; from pathlib import Path; sys.path.insert(0, str(Path(sys.argv[1]).parent)); runpy.run_path(sys.argv[1])['write_gh'](Path(sys.argv[2]))",
      helper, gh], { env, cwd, timeout: 10_000 });
  }
  const codecs = [];
  for (const pin of pins) codecs.push(await loadPin(pin));
  await runDaemon(codecs, false);
  assert.ok(!existsSync(audit), "Forge tool ran with network disabled");
  if (fixtureArg !== "--disabled-only") {
    await runDaemon(codecs, true);
    assert.ok(existsSync(audit), "Controlled forge executable was never called");
  }
} finally {
  rmSync(fixture, { recursive: true, force: true });
}
