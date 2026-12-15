import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const binary = resolve(process.argv[2]);
const scripts =
  process.env.PILSNER_WORKSPACE_SCRIPTS ??
  dirname(fileURLToPath(import.meta.url));
const workspacePackage = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspacePackage)("ws");
const { WSInboundMessageSchema, WSOutboundMessageSchema } = await import(
  new URL("./packages/protocol/dist/messages.js", workspacePackage)
);

const root = mkdtempSync(join(tmpdir(), "pilsner-projects-"));
const home = join(root, "home");
const firstDir = join(root, "First project");
const secondDir = join(root, "Other project");
const endpoint = join(home, "runtime/endpoint.json");
for (const directory of [home, firstDir, secondDir]) {
  mkdirSync(directory, { mode: 0o700 });
}
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({ listen: "127.0.0.1:0" }),
  { mode: 0o600 }
);
const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    })
  );

let ws;
let started = false;

function response(predicate) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => finish(new Error("Timed out waiting for the pinned response")),
      10_000
    );
    const message = (data, binary) => {
      if (binary) return;
      try {
        const frame = JSON.parse(data.toString());
        if (predicate(frame.message)) {
          finish(null, WSOutboundMessageSchema.parse(frame).message);
        }
      } catch (error) {
        finish(error);
      }
    };
    const close = () => finish(new Error("Host closed the fixture socket"));
    function finish(error, value) {
      clearTimeout(timer);
      ws.off("message", message);
      ws.off("close", close);
      ws.off("error", finish);
      if (error) reject(error);
      else resolve(value);
    }
    ws.on("message", message);
    ws.on("close", close);
    ws.on("error", finish);
  });
}

function send(frame) {
  ws.send(JSON.stringify(WSInboundMessageSchema.parse(frame)));
}

async function connect() {
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  ws = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
  await once(ws, "open");
  const ready = response(
    (message) =>
      message?.type === "status" && message.payload.status === "server_info"
  );
  send({
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  return (await ready).payload.serverId;
}

async function request(type, fields = {}) {
  const requestId = randomUUID();
  const reply = response(
    (message) => message?.payload?.requestId === requestId
  );
  send({ type: "session", message: { type, requestId, ...fields } });
  const message = await reply;
  assert.equal(message.type, type.replace(/request$/, "response"));
  return message.payload;
}

function createWorkspace(cwd, name) {
  return cli("workspace", "create", cwd, "--name", name).id;
}

function createAgent(workspaceId, title) {
  return cli(
    "rpc",
    "agent.create",
    JSON.stringify({ workspaceId, provider: "codex", title })
  ).id;
}

try {
  cli("daemon", "start");
  started = true;
  const firstProject = cli("project", "create", firstDir).id;
  const secondProject = cli("project", "create", secondDir).id;
  assert.notEqual(firstProject, secondProject);
  const first = createWorkspace(firstDir, "Workspace one");
  const sibling = createWorkspace(firstDir, "Workspace two");
  const other = createWorkspace(secondDir, "Independent workspace");
  assert.notEqual(first, sibling);
  const agents = [
    createAgent(first, "Agent one"),
    createAgent(sibling, "Agent two"),
    createAgent(other, "Independent agent"),
  ];
  const serverId = await connect();

  async function expectNames(firstName, customName = null) {
    const { projects } = await request("project.list.request");
    assert.equal(projects.length, 2);
    for (const [projectId, cwd, displayName, custom] of [
      [firstProject, firstDir, firstName, customName],
      [secondProject, secondDir, "Other project", null],
    ]) {
      const project = projects.find((entry) => entry.projectId === projectId);
      assert.ok(project, "Project should still be in the pinned list");
      assert.equal(project.projectRootPath, cwd);
      assert.equal(project.projectDisplayName, displayName);
      assert.equal(project.projectCustomName ?? null, custom);
    }
    for (const [workspaceId, projectId, displayName, custom] of [
      [first, firstProject, firstName, customName],
      [sibling, firstProject, firstName, customName],
      [other, secondProject, "Other project", null],
    ]) {
      const { workspace, error } = await request("fetch_workspace_request", {
        workspaceId,
      });
      assert.equal(error, null);
      assert.equal(workspace.id, workspaceId);
      assert.equal(workspace.projectId, projectId);
      assert.equal(workspace.projectDisplayName, displayName);
      assert.equal(workspace.projectCustomName ?? null, custom);
    }
    const { entries } = await request("fetch_agent_history_request");
    for (const [index, workspaceId] of [first, sibling, other].entries()) {
      const row = entries.find(({ agent }) => agent.id === agents[index]);
      assert.ok(row, "The original agent should still be listed");
      assert.equal(row.agent.workspaceId, workspaceId);
      assert.equal(
        row.project.projectName,
        index === 2 ? "Other project" : firstName
      );
    }
  }

  async function rename(projectId, input, expected) {
    const payload = await request("project.rename.request", {
      projectId,
      customName: input,
    });
    assert.equal(payload.projectId, projectId);
    assert.equal(payload.customName, expected);
    return payload;
  }

  await expectNames("First project");
  const controls = { kind: "directory", path: secondDir, projectId: firstProject };
  const grouped = await request("workspace.create.request", { source: controls });
  assert.equal(grouped.error, null);
  assert.equal(grouped.workspace.projectId, firstProject);
  assert.equal(grouped.workspace.workspaceDirectory, secondDir);
  const absent = await request("workspace.create.request", {
    source: { ...controls, projectId: "missing-project" },
  });
  assert.equal(absent.workspace, null);
  assert.match(absent.error, /project not found/i);
  const name = "Renamed project";
  let result = await rename(firstProject, "  " + name + "  ", name);
  assert.equal(result.accepted, true);
  assert.equal(result.error, null);
  await expectNames(name, name);

  assert.equal(cli("project", "create", firstDir).id, firstProject);
  const missing = "prj_00000000000000000000000000000000";
  result = await rename(missing, "Will not be stored", null);
  assert.equal(result.accepted, false);
  assert.match(result.error, /not found/i);
  await expectNames(name, name);

  ws.terminate();
  assert.equal(cli("daemon", "restart").serverId, serverId);
  assert.equal(await connect(), serverId);
  await expectNames(name, name);

  result = await rename(firstProject, "\t  ", null);
  assert.equal(result.accepted, true);
  assert.equal(result.error, null);
  await expectNames("First project");
  result = await rename(firstProject, null, null);
  assert.equal(result.accepted, true);
  assert.equal(result.error, null);
  console.log("PASS: pinned project rename, placement, persistence and reset");
} finally {
  ws?.terminate();
  if (started || existsSync(endpoint)) {
    cli("daemon", "stop");
    const deadline = Date.now() + 5000;
    while (existsSync(endpoint) && Date.now() < deadline) await delay(50);
    assert.ok(!existsSync(endpoint), "Fixture daemon did not stop");
  }
  rmSync(root, { recursive: true, force: true });
}
