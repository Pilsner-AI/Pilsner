import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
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

const scripts = process.env.PILSNER_WORKSPACE_SCRIPTS ?? dirname(fileURLToPath(import.meta.url));
const workspace = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspace)("ws");
const { WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound } =
  await import(new URL("./packages/protocol/dist/messages.js", workspace));

const ADD = "project.add.request";
const OPEN = "open_project_request";
const CREATE = "project.create_directory.request";
const session = (message) => ({ type: "session", message });

function checkCodec() {
  const requestId = "onboarding";
  for (const message of [
    { type: ADD, requestId, cwd: "/fixture/repo/" },
    { type: OPEN, requestId, cwd: "/fixture/repo/nested" },
    { type: CREATE, requestId, parentPath: "/fixture", name: "New project" },
  ]) {
    assert.deepEqual(inbound.parse(session(message)).message, message);
  }
  for (const message of [
    { type: ADD, requestId, cwd: 42 },
    { type: OPEN, requestId },
    { type: CREATE, requestId, parentPath: "/fixture", name: null },
  ]) {
    assert.equal(inbound.safeParse(session(message)).success, false);
  }
  for (const message of [
    { type: "project.add.response", payload: { requestId, project: null, error: "Missing", errorCode: "directory_not_found" } },
    { type: "open_project_response", payload: { requestId, workspace: null, error: "Missing", errorCode: "directory_not_found" } },
    { type: "project.create_directory.response", payload: { requestId, directoryPath: "/fixture/existing", project: null, error: "Exists", errorCode: "directory_exists" } },
  ]) {
    assert.deepEqual(outbound.parse(session(message)).message, message);
  }
}

checkCodec();
if (process.argv[2] === "--codec-only") {
  console.log("PASS: frozen project onboarding request and response codecs");
} else {
  assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
  await run(resolve(process.argv[2]));
}

async function run(binary) {
  const fixture = mkdtempSync(join(tmpdir(), "pilsner-project-onboarding-"));
  const home = join(fixture, "home");
  const repo = join(fixture, "Parent repo");
  const nested = join(repo, "Nested project");
  const alias = join(fixture, "Repo alias");
  const parent = join(fixture, "Create here");
  const absent = join(fixture, "Absent");
  const marker = join(fixture, "command-ran");
  const endpoint = join(home, "runtime/endpoint.json");
  const sockets = new Set();
  const env = { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir(), GIT_CONFIG_NOSYSTEM: "1" };
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    env, encoding: "utf8", timeout: 20_000,
  }));
  const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], {
    env, stdio: "ignore", timeout: 5000,
  });

  function expect(ws, predicate) {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => finish(new Error("Timed out waiting for a project onboarding response")), 10_000);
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
      auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8") },
    })));
    await ready;
    return ws;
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

  const assertProject = (project, path, id) => {
    assert.ok(project?.projectId, "A project ID must be returned");
    assert.equal(project.projectRootPath, realpathSync(path));
    if (id) assert.equal(project.projectId, id);
    return project.projectId;
  };
  const deny = (reply, field, code) => {
    assert.equal(reply[field], null);
    assert.equal(reply.errorCode, code);
    assert.ok(reply.error);
  };
  const add = (ws, cwd) => request(ws, ADD, { cwd });
  const open = (ws, cwd) => request(ws, OPEN, { cwd });
  const create = (ws, parentPath, name) => request(ws, CREATE, { parentPath, name });

  try {
    for (const directory of [home, repo, nested, parent]) mkdirSync(directory, { mode: 0o700 });
    git(repo, "init", "-q", "-b", "main");
    git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test",
      "-c", "core.hooksPath=/dev/null", "commit", "--allow-empty", "-qm", "Fixture");
    symlinkSync(repo, alias, "dir");
    const shell = "touch '" + marker.replaceAll("'", "'\\''") + "'";
    const config = JSON.stringify({
      worktree: { setup: shell },
      scripts: { sentinel: { command: shell } },
    });
    for (const dir of [repo, nested]) writeFileSync(join(dir, "pilsner.json"), config);
    const nonDirectory = join(repo, "pilsner.json");
    writeFileSync(join(home, "config.json"), JSON.stringify({ listen: "127.0.0.1:0" }), { mode: 0o600 });
    cli("daemon", "start");
    const ws = await connect();
    const peer = await connect();

    const first = await add(ws, repo);
    assert.equal(first.error, null);
    const projectId = assertProject(first.project, repo);
    assertProject((await add(peer, alias + "/")).project, repo, projectId);

    const child = await add(ws, nested);
    assert.equal(child.error, null);
    const childId = assertProject(child.project, nested);
    assert.notEqual(childId, projectId);
    assertProject((await add(peer, join(alias, "Nested project"))).project, nested, childId);
    const before = await request(ws, "fetch_workspaces_request", {});
    assert.deepEqual(before.entries, [], "Adding a project alone must not create a workspace");

    const [opened, again] = await Promise.all([open(ws, repo + "/"), open(peer, alias)]);
    assert.equal(opened.error, null);
    assert.equal(again.error, null);
    assert.equal(opened.workspace.projectId, projectId);
    assert.equal(opened.workspace.projectRootPath, realpathSync(repo));
    assert.equal(opened.workspace.workspaceDirectory, realpathSync(repo));
    assert.equal(again.workspace.id, opened.workspace.id);
    const childOpen = await open(ws, nested);
    assert.equal(childOpen.error, null);
    assert.equal(childOpen.workspace.projectId, childId);
    assert.equal(childOpen.workspace.workspaceDirectory, realpathSync(nested));
    assert.notEqual(childOpen.workspace.id, opened.workspace.id);
    assert.equal((await open(peer, join(alias, "Nested project"))).workspace.id, childOpen.workspace.id);

    for (const unavailable of [absent, nonDirectory]) {
      deny(await add(ws, unavailable), "project", "directory_not_found");
      deny(await open(ws, unavailable), "workspace", "directory_not_found");
    }
    const folder = "Created project";
    const created = await create(ws, parent, folder);
    assert.equal(created.error, null);
    assert.equal(created.errorCode, null);
    const path = join(parent, folder);
    assert.equal(created.directoryPath, realpathSync(path));
    const createdId = assertProject(created.project, path);
    assertProject((await add(peer, path)).project, path, createdId);
    const duplicate = await create(ws, parent, folder);
    deny(duplicate, "project", "directory_exists");
    assert.equal(duplicate.directoryPath, realpathSync(path));
    deny(await create(ws, absent, "Other project"), "project", "parent_directory_not_found");
    deny(await create(ws, parent, "../Escape"), "project", "invalid_name");
    assert.ok(!existsSync(join(fixture, "Escape")));

    for (const [type, fields] of [
      [ADD, { cwd: 1 }],
      [OPEN, {}],
      [CREATE, { parentPath: parent, name: null }],
    ]) {
      const result = await request(ws, type, fields, true);
      assert.equal(result.code, "invalid_request");
    }
    assert.deepEqual((await request(ws, "project.list.request", {})).projects.map((row) => row.projectId).sort(),
      [projectId, childId, createdId].sort());
    const after = await request(ws, "fetch_workspaces_request", {});
    assert.deepEqual(after.entries.map(({ id }) => id).sort(),
      [opened.workspace.id, childOpen.workspace.id].sort());
    assert.equal((await request(ws, "fetch_agent_history_request", {})).entries.length, 0);
    assert.ok(!existsSync(marker), "Onboarding must never execute project commands");
    for (const dir of [repo, nested]) assert.equal(readFileSync(join(dir, "pilsner.json"), "utf8"), config);
    console.log("PASS: pinned project registration, exact Git subdirectories, canonical reuse, and safe directory creation");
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
