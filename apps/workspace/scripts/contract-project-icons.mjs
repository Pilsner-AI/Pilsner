import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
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

const SET = "project.icon.set.request";
const GET = "project.icon.get.request";
const LEGACY = "project_icon_request";
const session = (message) => ({ type: "session", message });
const AUTOMATIC = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const CUSTOM = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";
const CHANGED = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNg+M8AAAICAQB7CYF4AAAAAElFTkSuQmCC";

function automaticRevision(bytes) {
  if (bytes === null) return "automatic:none:v1";
  return "automatic:" + createHash("sha256").update("image/png\0").update(bytes).digest("hex");
}

const reset = { type: "automatic" };
const upload = { type: "upload", data: CUSTOM };

function checkCodec({ WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound }) {
  const requestId = "icons";
  const projectId = "project-fixture";
  const cwd = "/fixture";
  for (const message of [
    { type: SET, projectId, requestId, source: upload },
    { type: SET, projectId, requestId, source: reset },
    { type: GET, projectId, requestId },
    { type: LEGACY, cwd, requestId },
  ]) {
    assert.deepEqual(inbound.parse(session(message)).message, message);
  }
  const url = { type: SET, projectId, requestId, source: { type: "url", url: "https://example.test/never-fetch" } };
  assert.equal(inbound.safeParse(session(url)).success, false);
  const icon = { mimeType: "image/png", data: CUSTOM };
  for (const [type, payload] of [
    ["project.icon.set.response", { projectId, accepted: true, error: null }],
    ["project.icon.set.response", { projectId, accepted: false, error: "Project not found" }],
    ["project.icon.get.response", { projectId, icon, error: null }],
    ["project.icon.get.response", { projectId, icon: null, error: "Project not found" }],
    ["project_icon_response", { cwd, icon, error: null }],
  ]) {
    const expected = { type, payload: { requestId, ...payload } };
    assert.deepEqual(outbound.parse(session(expected)).message, expected);
  }
}

const [binary, ...pins] = process.argv.slice(2);
assert.ok(binary, "Pass the path to the Rust pilsner executable or --codec-only");
if (pins.length) {
  assert.equal(pins.length, 3, "Expected optional DEPS PASEO_0_20_1 PASEO_0_21_3");
  const { withPinnedClients } = await import("../../../tests/pinned_clients.mjs");
  await withPinnedClients(...pins, async (label, sdk, WebSocket) => {
    checkCodec(sdk);
    await run(resolve(binary), sdk, WebSocket, label === "0.20.1");
    console.log("PASS: frozen " + label + " uploaded and reset the real Rust project icon");
  });
} else {
  const scripts = process.env.PILSNER_WORKSPACE_SCRIPTS ?? dirname(fileURLToPath(import.meta.url));
  const workspace = pathToFileURL(resolve(scripts, "../package.json"));
  const { WebSocket } = createRequire(workspace)("ws");
  const sdk = await import(new URL("./packages/protocol/dist/messages.js", workspace));
  checkCodec(sdk);
  if (binary === "--codec-only") {
    console.log("PASS: project icon request and response codecs");
  } else {
    await run(resolve(binary), sdk, WebSocket);
  }
}

async function run(binary, { WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound }, WebSocket,
                   legacyWorkspace = false) {
  const fixture = mkdtempSync(join(tmpdir(), "pilsner-project-icons-"));
  const home = join(fixture, "home");
  const repo = join(fixture, "Project");
  const publicDir = join(repo, "public");
  const alias = join(fixture, "Alias");
  const marker = join(fixture, "command-ran");
  const endpoint = join(home, "runtime/endpoint.json");
  const sockets = new Set();
  const env = { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir(), GIT_CONFIG_NOSYSTEM: "1" };
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    env, encoding: "utf8", timeout: 20_000,
  }));
  const git = (...args) => execFileSync("git", ["-C", repo, ...args], {
    env, stdio: "ignore", timeout: 5000,
  });

  function expect(ws, predicate) {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => finish(new Error("Timed out waiting for a project icon response")), 10_000);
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
      capabilities: { owned_subscriptions: true, explicit_event_subscriptions: true, project_updates: true },
      auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8") },
    })));
    const { payload } = await ready;
    assert.equal(payload.features.projectCustomIcon, true);
    return { ws, serverId: payload.serverId };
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

  const get = (ws, projectId) => request(ws, GET, { projectId });
  const set = (ws, projectId, source) => request(ws, SET, { projectId, source });
  const oldGet = (ws, cwd) => request(ws, LEGACY, { cwd });
  function assertIcon(response, base64) {
    assert.equal(response.error, null);
    assert.equal(response.icon?.mimeType, "image/png");
    assert.deepEqual(Buffer.from(response.icon.data, "base64"), Buffer.from(base64, "base64"));
  }
  function denied(response, key) {
    assert.equal(response[key], key === "icon" ? null : false);
    assert.ok(typeof response.error === "string" && response.error.length > 0);
  }

  try {
    mkdirSync(home, { mode: 0o700 });
    mkdirSync(publicDir, { recursive: true, mode: 0o700 });
    git("init", "-q", "-b", "main");
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "core.hooksPath=/dev/null", "commit", "--allow-empty", "-qm", "Fixture");
    symlinkSync(repo, alias, "dir");
    const localIcon = join(publicDir, "favicon.png");
    // If icon discovery accidentally treated private host state as a project,
    // it would have valid data to disclose.
    mkdirSync(join(home, "public"), { mode: 0o700 });
    writeFileSync(join(home, "public/favicon.png"), Buffer.from(CUSTOM, "base64"));
    const command = "touch '" + marker.replaceAll("'", "'\\''") + "'";
    const configPath = join(repo, "pilsner.json");
    const config = JSON.stringify({ worktree: { setup: command }, scripts: { probe: { command } } });
    writeFileSync(configPath, config);
    writeFileSync(join(home, "config.json"), JSON.stringify({
      listen: "127.0.0.1:0",
      providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .map(name => [name, { disabled: true, probe: false }])),
    }), { mode: 0o600 });
    cli("daemon", "start");
    const workspace = cli("workspace", "create", repo);
    assert.ok(workspace.projectId && workspace.id);
    const projectId = workspace.projectId;
    let { ws, serverId } = await connect();

    async function projections(custom) {
      const { projects } = await request(ws, "project.list.request", {});
      const project = projects.find((entry) => entry.projectId === projectId);
      assert.ok(project);
      assert.equal(project.projectRootPath, realpathSync(repo));
      const snapshot = legacyWorkspace ? null :
        await request(ws, "fetch_workspace_request", { workspaceId: workspace.id });
      if (snapshot) {
        assert.equal(snapshot.error, null);
        assert.equal(snapshot.workspace.projectId, projectId);
      }
      if (custom === null) {
        assert.equal(project.projectCustomIconRevision ?? null, null);
        if (snapshot) assert.equal(snapshot.workspace.projectCustomIconRevision ?? null, null);
      } else {
        assert.equal(project.projectCustomIconRevision, custom);
        if (snapshot) assert.equal(snapshot.workspace.projectCustomIconRevision, custom);
        assert.match(project.projectIconRevision, /^custom:[0-9a-f]{64}$/);
      }
      return project;
    }

    async function automaticProjection(bytes) {
      assert.equal((await projections(null)).projectIconRevision, automaticRevision(bytes));
      const response = await get(ws, projectId);
      if (bytes === null) {
        assert.equal(response.error, null);
        assert.equal(response.icon, null);
      } else {
        assertIcon(response, bytes);
      }
    }
    const writeAutomatic = (bytes) => writeFileSync(localIcon, Buffer.from(bytes, "base64"));

    await automaticProjection(null);
    writeAutomatic(AUTOMATIC);
    assertIcon(await oldGet(ws, alias + "/"), AUTOMATIC);
    const cachedMiss = await get(ws, projectId);
    assert.equal(cachedMiss.error, null);
    assert.equal(cachedMiss.icon, null);
    await automaticProjection(AUTOMATIC);

    // The ID lookup serves the last advertised snapshot; project.list refreshes it.
    writeAutomatic(CHANGED);
    assertIcon(await oldGet(ws, repo), CHANGED);
    assertIcon(await get(ws, projectId), AUTOMATIC);
    await automaticProjection(CHANGED);
    writeAutomatic(CHANGED);
    await automaticProjection(CHANGED);

    const { ws: observer } = await connect();
    const subscription = await request(observer, "session.events.set_subscription.request", { events: ["project.update"] });
    assert.ok(subscription.subscriptionId);
    const [applied, update] = await Promise.all([
      set(ws, projectId, upload),
      expect(observer, (message) => message?.type === "project.update" &&
        message.payload.project?.projectId === projectId &&
        message.payload.project.projectCustomIconRevision),
    ]);
    assert.equal(applied.projectId, projectId);
    assert.equal(applied.accepted, true);
    assert.equal(applied.error, null);
    const { projects } = await request(ws, "project.list.request", {});
    const revision = projects.find((entry) => entry.projectId === projectId)?.projectCustomIconRevision;
    assert.ok(typeof revision === "string" && revision.length > 0);
    const firstProjection = await projections(revision);
    assert.equal(update.payload.project.projectIconRevision, firstProjection.projectIconRevision);
    assert.ok(!JSON.stringify(update).includes(CUSTOM), "directory event contains image data");
    assertIcon(await get(observer, projectId), CUSTOM);
    observer.terminate();
    assertIcon(await get(ws, projectId), CUSTOM);
    // A new repository icon does not replace the custom icon.
    writeAutomatic(AUTOMATIC);
    assertIcon(await oldGet(ws, repo), AUTOMATIC);
    const svg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"/>').toString("base64");
    denied(await set(ws, projectId, { type: "upload", data: svg }), "accepted");
    denied(await set(ws, projectId, { type: "upload", data: "not a PNG" }), "accepted");
    assertIcon(await get(ws, projectId), CUSTOM);
    assert.equal((await projections(revision)).projectIconRevision, firstProjection.projectIconRevision);

    const unknown = "prj_00000000000000000000000000000000";
    denied(await get(ws, unknown), "icon");
    denied(await set(ws, unknown, upload), "accepted");
    denied(await oldGet(ws, home), "icon");

    ws.terminate();
    assert.equal(cli("daemon", "restart").serverId, serverId);
    const reconnected = await connect();
    assert.equal(reconnected.serverId, serverId);
    ws = reconnected.ws;
    assertIcon(await get(ws, projectId), CUSTOM);
    assert.equal((await projections(revision)).projectIconRevision, firstProjection.projectIconRevision);

    const cleared = await set(ws, projectId, reset);
    assert.equal(cleared.accepted, true);
    assert.equal(cleared.error, null);
    assertIcon(await get(ws, projectId), AUTOMATIC);
    assertIcon(await oldGet(ws, repo), AUTOMATIC);
    await automaticProjection(AUTOMATIC);
    rmSync(localIcon);
    assertIcon(await get(ws, projectId), AUTOMATIC);
    await automaticProjection(null);

    ws.terminate();
    writeAutomatic(CHANGED);
    assert.equal(cli("daemon", "restart").serverId, serverId);
    const restarted = await connect();
    assert.equal(restarted.serverId, serverId);
    ws = restarted.ws;
    assertIcon(await get(ws, projectId), CHANGED);
    await automaticProjection(CHANGED);
    assert.equal(cli("workspace", "archive", workspace.id).archived, true);
    denied(await get(ws, projectId), "icon");
    denied(await set(ws, projectId, upload), "accepted");
    assert.deepEqual(readFileSync(localIcon), Buffer.from(CHANGED, "base64"));
    assert.equal(readFileSync(configPath, "utf8"), config);
    assert.ok(!existsSync(marker), "Project icon operations must not run commands");
    console.log("PASS: project icon discovery, paired automatic snapshots, custom priority, restart, and denials");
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
