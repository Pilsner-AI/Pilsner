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

const root = mkdtempSync(join(tmpdir(), "pilsner-directory-sync-"));
const home = join(root, "home");
const cwd = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
for (const directory of [home, cwd]) mkdirSync(directory, { mode: 0o700 });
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

const sockets = new Set();
let started = false;

async function until(read, label) {
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const value = read();
    if (value !== undefined) return value;
    await delay(10);
  }
  throw new Error(label);
}

async function connect() {
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  const ws = new WebSocket("ws://" + listen + "/ws", {
    handshakeTimeout: 5000,
  });
  sockets.add(ws);
  const inbox = [];
  ws.on("message", (data, binary) => {
    if (!binary) inbox.push(JSON.parse(data.toString()));
  });
  await once(ws, "open");

  const send = (frame) =>
    ws.send(JSON.stringify(WSInboundMessageSchema.parse(frame)));
  const take = async (predicate, label) => {
    const index = await until(() => {
      const i = inbox.findIndex((frame) => predicate(frame.message));
      return i < 0 ? undefined : i;
    }, label);
    return WSOutboundMessageSchema.parse(inbox.splice(index, 1)[0]).message;
  };
  const request = async (
    type,
    fields = {},
    expected = type.replace(/request$/, "response")
  ) => {
    const requestId = randomUUID();
    send({ type: "session", message: { type, requestId, ...fields } });
    const reply = await take(
      (message) => message?.payload?.requestId === requestId,
      "No response to " + type
    );
    assert.equal(reply.type, expected);
    return reply.payload;
  };
  send({
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    capabilities: {
      owned_subscriptions: true,
      explicit_event_subscriptions: true,
      project_updates: true,
    },
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  const status = await take(
    (message) =>
      message?.type === "status" && message.payload.status === "server_info",
    "No server handshake"
  );
  assert.equal(status.payload.features.directorySync, true);
  return { request, take, inbox };
}

const directories = {
  projects: ["project.list.request", {}, "projects", (row) => row.projectId],
  workspaces: ["fetch_workspaces_request", {}, "entries", (row) => row.id],
  agents: [
    "fetch_agents_request",
    { scope: "active" },
    "entries",
    (row) => row.agent.id,
  ],
};
const kinds = Object.keys(directories);
const liveTypes = new Set([
  "project.update",
  "workspace_update",
  "agent_update",
]);

const cursor = ({ sync }) => ({
  generation: sync.generation,
  afterSeq: sync.headSeq,
});

async function read(client, kind, sync = {}, extra = {}) {
  const [type, fields, list, id] = directories[kind];
  const payload = await client.request(type, { ...fields, sync, ...extra });
  assert.ok(payload.sync?.generation, "Missing " + kind + " sync metadata");
  assert.ok(Number.isSafeInteger(payload.sync.headSeq));
  return { ...payload, rows: payload[list], ids: payload[list].map(id) };
}

function snapshot(page, reason) {
  assert.equal(page.sync.mode, "snapshot");
  assert.equal(page.sync.reason, reason);
  assert.deepEqual(page.sync.removals, []);
  for (const row of page.rows) {
    assert.ok(row.syncSeq > 0 && row.syncSeq <= page.sync.headSeq, row);
  }
}

function change(page, before) {
  assert.equal(page.sync.mode, "changes");
  assert.equal(page.sync.generation, before.sync.generation);
  assert.ok(page.sync.headSeq >= before.sync.headSeq);
  for (const row of page.rows) {
    assert.ok(row.syncSeq > before.sync.headSeq);
    assert.ok(row.syncSeq <= page.sync.headSeq);
  }
  for (const row of page.sync.removals) {
    assert.ok(row.seq > before.sync.headSeq && row.seq <= page.sync.headSeq);
  }
}

function createWorkspace(name) {
  return cli("workspace", "create", cwd, "--name", name).id;
}

function createAgent(workspaceId, title) {
  return cli(
    "rpc",
    "agent.create",
    JSON.stringify({ workspaceId, provider: "codex", title })
  ).id;
}

async function live(client, type, subscriptionId, before, match) {
  const { payload } = await client.take(
    (message) => message?.type === type && match(message.payload),
    "Missing sequenced " + type
  );
  assert.equal(payload.subscriptionId, subscriptionId);
  assert.equal(payload.generation, before.sync.generation);
  assert.ok(payload.seq > before.sync.headSeq, payload);
  return payload;
}

function assertNoLive(client) {
  assert.deepEqual(
    client.inbox.filter(({ message }) => liveTypes.has(message?.type)),
    [],
    "A different socket received a live directory update"
  );
}

try {
  cli("daemon", "start");
  started = true;
  const keeper = createWorkspace("Kept workspace");
  const archived = createWorkspace("Workspace to archive");
  const archivedAgent = createAgent(archived, "Agent to archive");
  const owner = await connect();
  const other = await connect();
  const eventOwner = await owner.request(
    "session.events.set_subscription.request",
    { events: ["project.update"] }
  );
  assert.ok(eventOwner.subscriptionId);
  const initial = {};
  for (const kind of kinds) {
    initial[kind] = await read(
      owner,
      kind,
      {},
      kind === "projects" ? {} : { subscribe: {} }
    );
    snapshot(initial[kind], "no_cursor");
    if (kind !== "projects") assert.ok(initial[kind].subscriptionId);
    const unchanged = await read(other, kind, cursor(initial[kind]));
    change(unchanged, initial[kind]);
    assert.deepEqual(unchanged.ids, []);
    assert.deepEqual(unchanged.sync.removals, []);
    assert.equal(unchanged.sync.headSeq, initial[kind].sync.headSeq);
    const ahead = await read(other, kind, {
      ...cursor(initial[kind]),
      afterSeq: initial[kind].sync.headSeq + 100,
    });
    snapshot(ahead, "cursor_expired");
    assert.deepEqual(ahead.ids, initial[kind].ids);
  }
  const [projectId] = initial.projects.ids;
  assert.ok(projectId);
  assert.ok(initial.workspaces.ids.includes(archived));
  assert.ok(initial.agents.ids.includes(archivedAgent));
  for (const [type, fields] of [
    ["fetch_agents_request", {}],
    ["fetch_agents_request", { scope: "active", filter: {} }],
    ["fetch_workspaces_request", { filter: { projectId } }],
  ]) {
    const error = await other.request(
      type,
      { ...fields, sync: {}, subscribe: {} },
      "rpc_error"
    );
    assert.equal(error.code, "invalid_request");
  }
  for (const kind of ["agents", "workspaces"]) {
    const background = await read(other, kind, cursor(initial[kind]), {
      includeBackground: true,
    });
    snapshot(background, "generation_changed");
    assert.notEqual(background.sync.generation, initial[kind].sync.generation);
  }
  const rejoined = await connect();
  const resumed = await read(rejoined, "agents", cursor(initial.agents), {
    subscribe: {},
  });
  change(resumed, initial.agents);
  assert.deepEqual(resumed.ids, []);

  // Releasing a subscription from another socket must not affect its owner.
  await other.request("subscription.release.request", {
    subscriptionId: initial.agents.subscriptionId,
  });
  const projectName = "Renamed while disconnected";
  const renamed = await owner.request("project.rename.request", {
    projectId,
    customName: projectName,
  });
  assert.equal(renamed.accepted, true);
  const projectLive = await live(
    owner,
    "project.update",
    eventOwner.subscriptionId,
    initial.projects,
    (p) => p.kind === "upsert" && p.project.projectId === projectId
  );
  assert.equal(projectLive.project.projectDisplayName, projectName);

  const workspace = createWorkspace("Workspace created after snapshot");
  const agent = createAgent(workspace, "Agent created after snapshot");
  const workspaceLive = await live(
    owner,
    "workspace_update",
    initial.workspaces.subscriptionId,
    initial.workspaces,
    (p) => p.kind === "upsert" && p.workspace.id === workspace
  );
  const agentLive = await live(
    owner,
    "agent_update",
    initial.agents.subscriptionId,
    initial.agents,
    (p) => p.kind === "upsert" && p.agent.id === agent
  );

  cli("agent", "archive", archivedAgent);
  cli("workspace", "archive", archived);
  const agentRemove = await live(
    owner,
    "agent_update",
    initial.agents.subscriptionId,
    initial.agents,
    (p) => p.kind === "remove" && p.agentId === archivedAgent
  );
  const workspaceRemove = await live(
    owner,
    "workspace_update",
    initial.workspaces.subscriptionId,
    initial.workspaces,
    (p) => p.kind === "remove" && p.id === archived
  );
  // The rejoined client saw zero rows during catch-up but still holds the
  // archived row. Its new subscription must receive the same removal.
  const rejoinedRemove = await live(
    rejoined,
    "agent_update",
    resumed.subscriptionId,
    resumed,
    (p) => p.kind === "remove" && p.agentId === archivedAgent
  );
  assert.equal(rejoinedRemove.seq, agentRemove.seq);

  const caught = {};
  for (const kind of kinds) {
    caught[kind] = await read(other, kind, cursor(initial[kind]));
    change(caught[kind], initial[kind]);
  }
  assert.equal(caught.projects.rows[0]?.projectDisplayName, projectName);
  assert.ok(caught.projects.rows[0]?.syncSeq >= projectLive.seq);
  assert.ok(
    caught.workspaces.rows.find((r) => r.id === workspace)?.syncSeq >=
      workspaceLive.seq
  );
  assert.ok(
    caught.agents.rows.find((r) => r.agent.id === agent)?.syncSeq >=
      agentLive.seq
  );
  assert.deepEqual(caught.workspaces.sync.removals, [
    { id: archived, seq: workspaceRemove.seq },
  ]);
  assert.deepEqual(caught.agents.sync.removals, [
    { id: archivedAgent, seq: agentRemove.seq },
  ]);
  assertNoLive(other);

  const disposable = createAgent(keeper, "Delete only this agent");
  const createdAgent = await live(
    owner, "agent_update", initial.agents.subscriptionId, caught.agents,
    (p) => p.kind === "upsert" && p.agent?.id === disposable
  );
  const checkpoint = await read(other, "agents", cursor(caught.agents));
  assert.ok(checkpoint.ids.includes(disposable));
  const deleted = await other.request(
    "delete_agent_request", { agentId: disposable }, "agent_deleted"
  );
  assert.equal(deleted.agentId, disposable);
  const deletion = await live(
    owner, "agent_update", initial.agents.subscriptionId, checkpoint,
    (p) => p.kind === "remove" && p.agentId === disposable
  );
  assert.ok(deletion.seq > createdAgent.seq);
  const reconciled = await read(other, "agents", cursor(checkpoint));
  assert.deepEqual(reconciled.sync.removals, [{ id: disposable, seq: deletion.seq }]);
  assertNoLive(other);

  const nextRoot = join(root, "new-project");
  mkdirSync(nextRoot);
  const next = cli("project", "create", nextRoot);
  const created = await live(
    owner,
    "project.update",
    eventOwner.subscriptionId,
    caught.projects,
    (p) => p.kind === "upsert" && p.project.projectId === next.id
  );
  assert.equal(created.project.projectRootPath, nextRoot);
  assert.equal(cli("project", "create", nextRoot).id, next.id);
  const projects = await read(owner, "projects", cursor(caught.projects));
  assert.deepEqual(projects.ids, [next.id]);
  assert.equal(projects.sync.headSeq, created.seq);
  assert.ok(
    !owner.inbox.some(
      ({ message }) =>
        message?.type === "project.update" &&
        message.payload.project?.projectId === next.id
    )
  );

  for (const ws of sockets) ws.terminate();
  sockets.clear();
  cli("daemon", "restart");
  const restarted = await connect();
  for (const kind of kinds) {
    const reset = await read(restarted, kind, cursor(caught[kind]));
    snapshot(reset, "generation_changed");
    assert.notEqual(reset.sync.generation, caught[kind].sync.generation);
    if (kind === "projects") {
      assert.equal(
        reset.rows.find((row) => row.projectId === projectId)
          ?.projectDisplayName,
        projectName
      );
      assert.deepEqual(reset.ids.toSorted(), [projectId, next.id].toSorted());
    } else if (kind === "workspaces") {
      assert.deepEqual(reset.ids.toSorted(), [keeper, workspace].toSorted());
    } else {
      assert.deepEqual(reset.ids, [agent]);
    }
  }
  console.log(
    "PASS: pinned directory sync cursors, replay, archive, deletion and ownership"
  );
} finally {
  for (const ws of sockets) ws.terminate();
  if (started || existsSync(endpoint)) {
    cli("daemon", "stop");
    await until(
      () => (!existsSync(endpoint) ? true : undefined),
      "Fixture daemon did not stop"
    );
  }
  rmSync(root, { recursive: true, force: true });
}
