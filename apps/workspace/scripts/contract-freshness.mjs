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
const root = mkdtempSync(join(tmpdir(), "pilsner-freshness-"));
const home = join(root, "home");
const cwd = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
const provider = join(root, "pi.py");
mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(
  provider,
  String.raw`
import json, sys
def send(value):
    print(json.dumps(value), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    kind = req["type"]
    data = {}
    if kind == "get_state":
        data = {"sessionFile": "freshness-fixture"}
    elif kind == "get_available_models":
        data = {"models": []}
    elif kind == "get_session_stats":
        data = {}
    elif kind != "prompt":
        raise AssertionError(kind)
    send({"type":"response","id":req["id"],"command":kind,"success":True,"data":data})
    if kind == "prompt":
        send({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"reply: " + req["message"]}})
        send({"type":"agent_end","messages":[{"role":"assistant","stopReason":"stop"}]})
`
);
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(
        ["claude", "codex", "copilot", "omp", "opencode"].map((id) => [
          id,
          { disabled: true },
        ])
      ),
      pi: { command: "/usr/bin/python3", args: ["-B", provider], probe: false },
    },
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

async function connect(owned = true) {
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
    return WSOutboundMessageSchema.parse(inbox.splice(index, 1)[0]).message;
  };
  send({
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    capabilities: {
      owned_subscriptions: owned,
      timeline_rewind_operations: true,
    },
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  const status = await take(
    (frame) => frame?.type === "status",
    "missing handshake"
  );
  assert.equal(status.payload.features.timelineFreshnessCheck, true);
  assert.equal(status.payload.features.agentForkContext, true);
  assert.equal(status.payload.features.agentForkContextCursor, true);
  return {
    take,
    rpc: async (type, params) => {
      const requestId = randomUUID();
      send({ type: "session", message: { type, requestId, ...params } });
      const response = await take(
        (frame) => frame?.payload?.requestId === requestId,
        "missing response: " + type
      );
      assert.equal(
        response.type,
        type.replace(/request$/, "response"),
        JSON.stringify(response)
      );
      return response.payload;
    },
    assertNoStream: (subscriptionId, agentId, after) =>
      assert.ok(
        !inbox.some(
          ({ message }) =>
            message?.type === "agent_stream" &&
            message.payload.subscriptionId === subscriptionId &&
            message.payload.agentId === agentId &&
            message.payload.seq > after
        ),
        "released subscription received a new row"
      ),
    close: () => {
      sockets.delete(ws);
      ws.terminate();
    },
  };
}

const subscribe = (wire, agentIds, cursors) =>
  wire.rpc("agent.timeline.set_subscription.request", { agentIds, cursors });
const release = (wire, subscriptionId) =>
  wire.rpc("subscription.release.request", { subscriptionId });
const history = (wire, agentId, options = {}) =>
  wire.rpc("fetch_agent_timeline_request", { agentId, ...options });
const wait = (wire, agentId) =>
  wire.rpc("wait_for_finish_request", { agentId, timeoutMs: 8_000 });

async function writePrompt(writer, agentId, text) {
  const result = await writer.rpc("send_agent_message_request", {
    agentId,
    text,
    messageId: randomUUID(),
  });
  assert.equal(result.accepted, true, JSON.stringify(result));
  assert.equal((await wait(writer, agentId)).status, "idle");
}

function matchRow(agentId, subscriptionId, type, text) {
  return (message) =>
    message?.type === "agent_stream" &&
    message.payload.agentId === agentId &&
    message.payload.subscriptionId === subscriptionId &&
    message.payload.event.item?.type === type &&
    message.payload.event.item.text === text;
}

try {
  cli("daemon", "start");
  started = true;
  ({ listen } = JSON.parse(readFileSync(endpoint, "utf8")));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  const { id: workspaceId } = cli("workspace", "create", cwd);
  const writer = await connect();
  let reader = await connect();
  const create = async (title) => {
    const response = await writer.rpc("agent.create.request", {
      workspaceId,
      config: { provider: "pi", cwd, title },
    });
    assert.equal(response.error, null);
    await writePrompt(writer, response.agent.id, title);
    return response.agent.id;
  };
  const currentId = await create("current");
  const staleId = await create("stale");
  const foreignId = await create("foreign");
  const unknownId = "unknown-freshness-fixture";
  const noCursorId = "included-without-cursor";
  const omittedId = "extra-cursor-without-subscription";
  const head = (await history(writer, currentId)).endCursor;
  const staleHead = (await history(writer, staleId)).endCursor;
  const foreignHead = (await history(writer, foreignId)).endCursor;
  assert.ok(head && staleHead && foreignHead && staleHead.seq > 1);

  const ids = [unknownId, foreignId, currentId, currentId, noCursorId, staleId];
  const state = await subscribe(reader, ids, {
    [currentId]: head,
    [staleId]: { ...staleHead, seq: staleHead.seq - 1 },
    [foreignId]: { ...foreignHead, epoch: "foreign-fixture-epoch" },
    [unknownId]: head,
    [omittedId]: head,
  });
  assert.ok(state.subscriptionId);
  assert.deepEqual(state.agentIds, [...new Set(ids)].sort());
  assert.deepEqual(state.timelines, {
    [currentId]: "current",
    [staleId]: "behind",
    [foreignId]: "behind",
    [unknownId]: "behind",
  });
  assert.deepEqual(Object.keys(state.agents), [currentId]);
  assert.equal(state.agents[currentId].id, currentId);
  assert.equal(state.agents[currentId].title, "current");

  const legacy = await connect(false);
  const previous = await subscribe(legacy, [currentId, currentId]);
  assert.deepEqual(previous.agentIds, [currentId]);
  assert.equal(previous.subscriptionId, undefined);
  assert.equal(previous.timelines, undefined);
  assert.equal(previous.agents, undefined);
  legacy.close();

  // A release from the wrong socket must not detach the reader's owner.
  await release(writer, state.subscriptionId);
  const nextPrompt = "writer advances the timeline";
  await writePrompt(writer, currentId, nextPrompt);
  const delivered = [];
  for (const [type, text] of [
    ["user_message", nextPrompt],
    ["assistant_message", "reply: " + nextPrompt],
  ]) {
    const frame = await reader.take(
      matchRow(currentId, state.subscriptionId, type, text),
      "missing live " + type
    );
    assert.equal(frame.payload.epoch, head.epoch);
    delivered.push(frame.payload.seq);
  }
  const advanced = await history(writer, currentId, {
    direction: "after",
    cursor: head,
    projection: "canonical",
  });
  assert.deepEqual(
    delivered,
    advanced.entries
      .filter(({ item }) =>
        ["user_message", "assistant_message"].includes(item.type)
      )
      .map((entry) => entry.seqStart)
  );
  assert.ok(advanced.endCursor.seq > head.seq);

  const witness = await subscribe(writer, [currentId], {
    [currentId]: advanced.endCursor,
  });
  assert.equal(witness.timelines[currentId], "current");
  assert.equal(
    (await release(reader, state.subscriptionId)).subscriptionId,
    state.subscriptionId
  );
  const releasedPrompt = "released socket must stay quiet";
  await writePrompt(writer, currentId, releasedPrompt);
  await writer.take(
    matchRow(
      currentId,
      witness.subscriptionId,
      "assistant_message",
      "reply: " + releasedPrompt
    ),
    "release affected another socket"
  );
  const latest = await history(reader, currentId);
  const pageText = (page) => page.entries.map(({ item }) => item.text);
  const tail = await history(reader, currentId, { wholeTurns: true, limit: 1 });
  assert.deepEqual(pageText(tail), [
    releasedPrompt,
    "reply: " + releasedPrompt,
  ]);
  assert.equal(tail.hasOlder, true);
  const older = await history(reader, currentId, {
    direction: "before",
    cursor: tail.startCursor,
    wholeTurns: true,
    limit: 1,
    mergeWindow: true,
  });
  assert.equal(older.mergeWindow, true);
  assert.deepEqual(pageText(older), [nextPrompt, "reply: " + nextPrompt]);
  const partial = await history(reader, currentId, {
    cursor: head,
    wholeTurns: true,
    limit: 1,
  });
  assert.equal(partial.direction, "after");
  assert.deepEqual(pageText(partial), [nextPrompt]);
  assert.equal(partial.hasNewer, true);
  for (const stale of [true, false]) {
    const cursor = {
      epoch: stale ? "previous-epoch" : latest.epoch,
      seq: latest.endCursor.seq + 5,
    };
    const reset = await history(reader, currentId, {
      cursor,
      wholeTurns: true,
      limit: 1,
    });
    assert.equal(reset.reset, true);
    assert.equal(reset.staleCursor, stale);
    assert.equal(reset.gap, !stale);
    assert.deepEqual(pageText(reset), pageText(tail));
  }
  const missing = await history(reader, unknownId, { mergeWindow: true });
  assert.ok(missing.error);
  assert.equal(missing.agent, null);
  assert.equal(missing.mergeWindow, true);
  assert.deepEqual(missing.entries, []);
  console.log(
    "PASS: whole-turn paging, incremental catch-up, stale and restored-ahead resets."
  );
  reader.assertNoStream(
    state.subscriptionId,
    currentId,
    advanced.endCursor.seq
  );
  reader.close();

  reader = await connect();
  const reconnectBehind = await subscribe(reader, [currentId], {
    [currentId]: advanced.endCursor,
  });
  assert.deepEqual(reconnectBehind.timelines, { [currentId]: "behind" });
  assert.deepEqual(reconnectBehind.agents, {});
  const reconnectCurrent = await subscribe(reader, [currentId], {
    [currentId]: latest.endCursor,
  });
  assert.deepEqual(reconnectCurrent.timelines, { [currentId]: "current" });
  assert.equal(reconnectCurrent.agents[currentId].id, currentId);
  assert.notEqual(reconnectCurrent.subscriptionId, state.subscriptionId);
  console.log(
    "PASS: pinned timeline freshness, gap-free live advance, socket-local release and reconnect."
  );

  const fork = (fields = {}) =>
    reader.rpc("agent.fork_context.request", { agentId: currentId, ...fields });
  const firstReply = latest.entries.find(
    ({ item }) => item.type === "assistant_message"
  );
  const firstPrompt = latest.entries.find(
    ({ item }) => item.type === "user_message"
  );
  const boundaryCursor = { epoch: latest.epoch, seq: firstReply.seqEnd };
  const early = await fork({ boundaryCursor });
  assert.equal(early.error, null);
  assert.deepEqual(early.boundaryCursor, boundaryCursor);
  assert.equal(early.attachment.contextKind, "chat_history");
  assert.match(early.attachment.text, /\[Assistant\] reply: current/);
  assert.ok(!early.attachment.text.includes(nextPrompt));
  assert.ok(!early.attachment.text.includes(releasedPrompt));
  const byId = await fork({ boundaryMessageId: firstPrompt.item.messageId });
  assert.equal(byId.error, null);
  assert.equal(byId.itemCount, 1);
  assert.match(byId.attachment.text, /\[User\] current/);
  assert.ok(!byId.attachment.text.includes("[Assistant]"));
  const whole = await fork();
  assert.equal(whole.error, null);
  assert.ok(whole.attachment.text.includes(releasedPrompt));
  for (const invalid of [
    { boundaryCursor: { ...boundaryCursor, epoch: "different-timeline" } },
    { boundaryCursor: { ...boundaryCursor, seq: latest.endCursor.seq + 1 } },
    { boundaryMessageId: "no-such-message" },
    { agentId: unknownId },
  ]) {
    const rejected = await fork(invalid);
    assert.ok(rejected.error, JSON.stringify(rejected));
    assert.equal(rejected.attachment, null);
    assert.equal(rejected.itemCount, 0);
  }
  const forwarded = await reader.rpc("send_agent_message_request", {
    agentId: foreignId,
    text: "Continue independently",
    messageId: randomUUID(),
    attachments: [early.attachment],
  });
  assert.equal(forwarded.accepted, true);
  assert.equal((await wait(reader, foreignId)).status, "idle");
  const branch = await history(reader, foreignId);
  assert.equal(
    branch.entries.filter(({ item }) => item.type === "user_message").at(-1)
      .item.text,
    "Continue independently"
  );
  const response = branch.entries
    .filter(({ item }) => item.type === "assistant_message")
    .at(-1).item.text;
  assert.equal(response.split("<chat-history-summary>").length, 2);
  assert.ok(response.includes("[Assistant] reply: current"));
  assert.ok(!response.includes(nextPrompt));
  assert.deepEqual(
    (await history(reader, currentId)).endCursor,
    latest.endCursor
  );
  console.log(
    "PASS: cursor and prompt fork boundaries, stale and unknown rejection, isolated context delivery."
  );
  writer.close();
  reader.close();
  cli("daemon", "stop");
  await until(() => !existsSync(endpoint), "Daemon did not stop");
  started = false;
  cli("daemon", "start");
  started = true;
  ({ listen } = JSON.parse(readFileSync(endpoint, "utf8")));
  reader = await connect();
  const cold = await subscribe(reader, [currentId], {
    [currentId]: latest.endCursor,
  });
  assert.deepEqual(cold.timelines, { [currentId]: "behind" });
  assert.deepEqual(cold.agents, {});
  assert.deepEqual(
    (await history(reader, currentId)).endCursor,
    latest.endCursor
  );
  console.log(
    "PASS: a cold host requests reconciliation without starting a saved provider."
  );
} finally {
  for (const socket of sockets) socket.terminate();
  try {
    if (started) {
      cli("daemon", "stop");
      await until(() => !existsSync(endpoint), "Daemon did not stop");
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
