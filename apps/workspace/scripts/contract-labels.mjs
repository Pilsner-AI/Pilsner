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
const workspace = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspace)("ws");
const { WSInboundMessageSchema, WSOutboundMessageSchema } = await import(
  new URL("./packages/protocol/dist/messages.js", workspace)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-labels-"));
const home = join(root, "home");
const cwd = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(
      ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [
        id,
        { disabled: true },
      ])
    ),
  }),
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
let listen,
  started = false;

async function until(read, label) {
  const deadline = Date.now() + 8_000;
  while (Date.now() < deadline) {
    const value = read();
    if (value) return value;
    await delay(10);
  }
  throw new Error(label);
}

async function connect() {
  const ws = new WebSocket("ws://" + listen + "/ws");
  sockets.add(ws);
  const inbox = [];
  ws.on("message", (data, binary) => {
    if (!binary) inbox.push(JSON.parse(data.toString()));
  });
  await once(ws, "open");
  const send = (value) =>
    ws.send(JSON.stringify(WSInboundMessageSchema.parse(value)));
  const take = async (match, label) => {
    const [index] = await until(() => {
      const index = inbox.findIndex((frame) => match(frame.message));
      return index === -1 ? undefined : [index];
    }, label);
    const frame = inbox.splice(index, 1)[0];
    const parsed = WSOutboundMessageSchema.safeParse(frame);
    assert.ok(
      parsed.success,
      "Pinned codec refused frame: " + JSON.stringify(frame)
    );
    return parsed.data.message;
  };
  send({
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    capabilities: { owned_subscriptions: true },
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  await take((frame) => frame?.type === "status", "missing handshake");
  return {
    take,
    rpc: async (
      type,
      params,
      expected = type.replace(/request$/, "response")
    ) => {
      const requestId = randomUUID();
      send({ type: "session", message: { type, requestId, ...params } });
      const response = await take(
        (frame) => frame?.payload?.requestId === requestId,
        "missing response: " + type
      );
      assert.equal(response.type, expected, JSON.stringify(response));
      return response.payload;
    },
    noUpdates: (subscriptionId) =>
      assert.ok(
        !inbox.some(
          ({ message }) =>
            message?.type === "workspace.label.update" &&
            message.payload.subscriptionId === subscriptionId
        ),
        "unexpected label update"
      ),
    close: () => {
      sockets.delete(ws);
      ws.terminate();
    },
  };
}

const list = (wire, params = {}) =>
  wire.rpc("workspace.label.list.request", params);
const sync = ({ sync: { generation, headSeq: afterSeq } }) => ({
  generation,
  afterSeq,
});
const assign = (wire, workspaceId, name, color, assigned = true) =>
  wire.rpc("workspace.label.assignment.set.request", {
    workspaceId,
    label: { name, color },
    assigned,
  });
const rename = (wire, name, newName, color) =>
  wire.rpc("workspace.label.update.request", { name, newName, color });
const release = (wire, subscriptionId) =>
  wire.rpc("subscription.release.request", { subscriptionId });
const workspaceRow = async (wire, workspaceId) => {
  const { entries } = await wire.rpc("fetch_workspaces_request", {});
  const row = entries.find(({ id }) => id === workspaceId);
  assert.ok(row, "missing workspace in directory");
  return row;
};
async function nextUpdate(wire, subscriptionId) {
  const { payload } = await wire.take(
    (message) =>
      message?.type === "workspace.label.update" &&
      message.payload.subscriptionId === subscriptionId,
    "missing label update"
  );
  return payload;
}

function start() {
  const host = cli("daemon", "start");
  started = true;
  ({ listen } = JSON.parse(readFileSync(endpoint, "utf8")));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  return host;
}

async function stop() {
  for (const socket of sockets) socket.terminate();
  sockets.clear();
  if (!started) return;
  cli("daemon", "stop");
  await until(() => !existsSync(endpoint), "Daemon did not stop");
  started = false;
}

try {
  const host = start();
  const second = join(root, "second-project");
  mkdirSync(second);
  const first = cli("workspace", "create", cwd);
  const other = cli("workspace", "create", second);
  let writer = await connect();
  const draft = {
    idempotencyKey: randomUUID(),
    workspaceId: first.id,
    config: { provider: "codex", cwd, title: "Metadata fixture" },
    metadata: { origin: "wire" },
    labels: { untouched: "one", stage: "initial" },
  };
  const create = (request) => writer.rpc("agent.create.request", request);
  const { agent, error } = await create(draft);
  assert.equal(error, null);
  assert.deepEqual(agent.metadata, draft.metadata);
  assert.deepEqual(agent.labels, draft.labels);
  const edit = (patch) =>
    writer.rpc("update_agent_request", { agentId: agent.id, ...patch });
  assert.ok(
    (await edit({ name: "  Edited  ", labels: { stage: "next" } })).accepted
  );
  assert.ok((await edit({ name: " ", labels: { retained: "yes" } })).accepted);
  assert.equal((await edit({ name: "   ", labels: {} })).accepted, false);
  assert.equal(
    (await edit({ name: "Refused", labels: { "paseo.parent-agent-id": "x" } }))
      .accepted,
    false
  );
  const expected = { untouched: "one", stage: "next", retained: "yes" };
  const replay = await create(draft);
  assert.equal(replay.agent.id, agent.id);
  assert.equal(replay.agent.title, "Edited");
  assert.deepEqual(replay.agent.labels, expected);
  for (const patch of [{ labels: {} }, { metadata: { origin: "other" } }]) {
    const conflict = await create({ ...draft, ...patch });
    assert.equal(conflict.agent, null);
    assert.match(conflict.error, /different input/);
  }
  const owner = await connect();
  const witness = await connect();
  const subscription = await list(owner, { subscribe: {} });
  const observer = await list(witness, { subscribe: {} });
  assert.ok(subscription.subscriptionId && observer.subscriptionId);
  assert.notEqual(subscription.subscriptionId, observer.subscriptionId);
  assert.deepEqual(subscription.labels, []);
  assert.equal(subscription.sync.mode, "snapshot");
  assert.equal(subscription.sync.generation, observer.sync.generation);

  const original = { name: "Release Ready", color: "violet" };
  const changed = { name: "Reviewed", color: "emerald" };
  const lasting = { name: "Keep Me", color: "sky" };
  // Only the catalog creation publishes an upsert. Assigning the same key
  // to the same or another workspace must not allocate another sequence.
  await release(writer, subscription.subscriptionId);
  const created = await assign(
    writer,
    first.id,
    " \tRelease   Ready\n ",
    "violet"
  );
  assert.deepEqual(created.label, original);
  assert.deepEqual(created.workspaceLabels, [original.name]);
  const creation = await nextUpdate(owner, subscription.subscriptionId);
  assert.deepEqual(await nextUpdate(witness, observer.subscriptionId), {
    ...creation,
    subscriptionId: observer.subscriptionId,
  });
  assert.equal(creation.kind, "upsert");
  assert.equal(creation.generation, subscription.sync.generation);
  assert.deepEqual(creation.label, original);
  assert.deepEqual(
    await assign(writer, first.id, "release ready", "red").then(
      ({ workspaceLabels }) => workspaceLabels
    ),
    [original.name]
  );
  assert.deepEqual(
    (await assign(writer, other.id, "RELEASE READY", "red")).label,
    original
  );
  const createdHead = await list(writer, { sync: sync(subscription) });
  assert.equal(createdHead.sync.mode, "changes");
  assert.deepEqual(createdHead.labels, [original]);
  assert.equal(createdHead.sync.headSeq, creation.seq);
  assert.deepEqual(createdHead.sync.removals, []);
  await list(owner);
  owner.noUpdates(subscription.subscriptionId);
  assert.deepEqual((await workspaceRow(writer, first.id)).labels, [
    original.name,
  ]);
  assert.deepEqual((await workspaceRow(writer, other.id)).labels, [
    original.name,
  ]);

  const update = await rename(
    writer,
    "RELEASE ready",
    "  Reviewed  ",
    "emerald"
  );
  assert.deepEqual(update.label, changed);
  assert.equal(update.affectedWorkspaceCount, 2);
  const renaming = await nextUpdate(owner, subscription.subscriptionId);
  await nextUpdate(witness, observer.subscriptionId);
  assert.equal(renaming.previousName, original.name);
  assert.deepEqual(renaming.label, changed);
  const delta = await list(writer, { sync: sync(createdHead) });
  assert.equal(delta.sync.mode, "changes");
  assert.deepEqual(delta.labels, [changed]);
  assert.deepEqual(delta.sync.removals, [
    { name: original.name, seq: renaming.seq },
  ]);
  assert.deepEqual((await workspaceRow(writer, other.id)).labels, [
    changed.name,
  ]);

  assert.equal(
    (
      await writer.rpc("workspace.label.delete.inspect.request", {
        name: " reviewed ",
      })
    ).affectedWorkspaceCount,
    2
  );
  await release(owner, subscription.subscriptionId);
  await assign(writer, other.id, lasting.name, lasting.color);
  const extra = await nextUpdate(witness, observer.subscriptionId);
  assert.deepEqual(extra.label, lasting);
  await list(owner);
  owner.noUpdates(subscription.subscriptionId);
  for (const [newName, code] of [
    ["keep  me", "label_name_taken"],
    ["\t ", "label_name_empty"],
  ]) {
    const error = await writer.rpc(
      "workspace.label.update.request",
      {
        name: changed.name,
        newName,
        color: "red",
      },
      "rpc_error"
    );
    assert.equal(error.code, code);
  }
  const preDelete = await list(writer);
  assert.deepEqual(
    [...preDelete.labels].sort((a, b) => a.name.localeCompare(b.name)),
    [lasting, changed]
  );
  const removed = await writer.rpc("workspace.label.delete.request", {
    name: "REVIEWED",
  });
  assert.equal(removed.affectedWorkspaceCount, 2);
  const deletion = await nextUpdate(witness, observer.subscriptionId);
  assert.equal(deletion.kind, "remove");
  assert.equal(deletion.name, changed.name);
  const deletionDelta = await list(writer, { sync: sync(preDelete) });
  assert.equal(deletionDelta.sync.mode, "changes");
  assert.deepEqual(deletionDelta.sync.removals, [
    { name: changed.name, seq: deletion.seq },
  ]);
  assert.deepEqual(deletionDelta.labels, []);
  assert.deepEqual((await workspaceRow(writer, first.id)).labels ?? [], []);
  assert.deepEqual((await workspaceRow(writer, other.id)).labels, [
    lasting.name,
  ]);

  const title = (value) =>
    writer.rpc("workspace.title.set.request", {
      workspaceId: first.id,
      title: value,
    });
  const pin = (pinned) =>
    writer.rpc("workspace.pin.set.request", { workspaceId: first.id, pinned });
  const derivedName = (await workspaceRow(writer, first.id)).name;
  assert.equal(
    (await title("  A new workspace title  ")).title,
    "A new workspace title"
  );
  assert.equal(
    (await workspaceRow(writer, first.id)).name,
    "A new workspace title"
  );
  assert.equal((await title(null)).title, null);
  assert.equal((await workspaceRow(writer, first.id)).name, derivedName);
  const pinned = await pin(true);
  assert.ok(pinned.accepted && !Number.isNaN(Date.parse(pinned.pinnedAt)));
  assert.equal(
    (await workspaceRow(writer, first.id)).pinnedAt,
    pinned.pinnedAt
  );
  assert.equal((await pin(false)).pinnedAt, null);
  assert.equal((await workspaceRow(writer, first.id)).pinnedAt ?? null, null);

  for (const [kind, binding] of [
    ["workspace", { workspaceId: first.id }],
    ["agent", { agentId: agent.id }],
  ]) {
    const metadata = (patch) =>
      writer.rpc(kind + ".metadata.update.request", { ...binding, patch });
    const initial = await metadata({
      contract: { keep: 1, remove: 2 },
      discarded: true,
    });
    assert.equal(initial.accepted, true);
    assert.deepEqual(initial.metadata.contract, { keep: 1, remove: 2 });
    const replaced = await metadata({ contract: { keep: 3 }, discarded: null });
    assert.equal(replaced.accepted, true);
    assert.deepEqual(replaced.metadata.contract, { keep: 3 });
    assert.equal(replaced.metadata.discarded, undefined);
  }
  await stop();
  assert.equal(start().serverId, host.serverId);
  writer = await connect();
  const persisted = await list(writer, { sync: sync(deletionDelta) });
  assert.deepEqual(persisted.labels, [lasting]);
  assert.equal(persisted.sync.mode, "snapshot");
  assert.notEqual(persisted.sync.generation, deletionDelta.sync.generation);
  assert.deepEqual(persisted.sync.removals, []);
  assert.deepEqual((await workspaceRow(writer, other.id)).labels, [
    lasting.name,
  ]);
  assert.deepEqual((await workspaceRow(writer, first.id)).metadata.contract, {
    keep: 3,
  });
  const fetchedAgent = await writer.rpc("fetch_agent_request", {
    agentId: agent.id,
  });
  assert.deepEqual(fetchedAgent.agent.metadata.contract, { keep: 3 });
  assert.equal(fetchedAgent.agent.metadata.origin, "wire");
  assert.equal(fetchedAgent.agent.title, "Edited");
  assert.deepEqual(fetchedAgent.agent.labels, expected);
  console.log(
    "PASS: pinned label sync and restart; workspace titles, pins, agent edits, creation receipts and metadata patches."
  );
} finally {
  try {
    await stop();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
