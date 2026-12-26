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
const fixture = fileURLToPath(
  new URL("./test-support/attachment-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-senders-"));
const home = join(root, "home");
const cwd = join(root, "project");
const journal = join(root, "native.jsonl");
const held = "Hold the recipient turn";
const fixturePng =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const endpoint = join(home, "runtime/endpoint.json");
const password = "synthetic sender contract password";
const passwordFile = join(home, "password");
mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(passwordFile, password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile,
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, journal, held, fixturePng],
        env: { PILSNER_TEST_MESSENGER: binary },
        modes: [{ id: "review", label: "Review" }],
        probe: false,
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    }),
  );
const sockets = new Set();
let listen,
  started = false;

async function until(read, label) {
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const value = read();
    if (value) return value;
    await delay(10);
  }
  throw new Error(label);
}

function start() {
  const host = cli("daemon", "start");
  started = true;
  ({ listen } = JSON.parse(readFileSync(endpoint, "utf8")));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  return host;
}

async function stop() {
  for (const ws of sockets) ws.terminate();
  sockets.clear();
  if (!started) return;
  cli("daemon", "stop");
  await until(() => !existsSync(endpoint), "Daemon did not stop");
  started = false;
}

async function connect(capable = true, asPassword = false) {
  const ws = new WebSocket("ws://" + listen + "/ws");
  sockets.add(ws);
  const inbox = [];
  ws.on("message", (data, binary) => {
    if (!binary) inbox.push(JSON.parse(data.toString()));
  });
  await once(ws, "open");
  const send = (frame) =>
    ws.send(JSON.stringify(WSInboundMessageSchema.parse(frame)));
  const request = (type, args) => {
    const requestId = randomUUID();
    send({ type: "session", message: { type, requestId, ...args } });
    return requestId;
  };
  const take = async (predicate, label) => {
    const index = await until(() => {
      const i = inbox.findIndex((frame) => predicate(frame.message));
      return i === -1 ? undefined : [i];
    }, label);
    const frame = inbox.splice(index[0], 1)[0];
    const parsed = WSOutboundMessageSchema.safeParse(frame);
    assert.ok(
      parsed.success,
      "Pinned codec refused frame: " + JSON.stringify(frame),
    );
    return parsed.data.message;
  };
  const reply = async (type, id) => {
    const message = await take(
      (frame) => frame?.payload?.requestId === id,
      "Timed out waiting for " + type,
    );
    assert.equal(message.type, type);
    return message.payload;
  };
  send({
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    capabilities: {
      ...(capable ? { agent_active_turn_behaviors: true } : {}),
      owned_subscriptions: true,
      explicit_event_subscriptions: true,
    },
    auth: asPassword ? { kind: "password", password } : {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  const info = await take((frame) => frame?.type === "status", "No server handshake");
  assert.equal(info.payload.features.agentMessageProvenance === true, !asPassword);
  return {
    request,
    reply,
    rpc: (type, args) =>
      reply(type.replace(/request$/, "response"), request(type, args)),
    pending: (id) =>
      inbox.some((frame) => frame.message?.payload?.requestId === id),
    close: () => {
      sockets.delete(ws);
      ws.terminate();
    },
  };
}

const native = () =>
  existsSync(journal)
    ? readFileSync(journal, "utf8").trim().split("\n").map(JSON.parse)
    : [];
const prompts = () =>
  native()
    .filter((entry) => entry.method === "turn/start")
    .map((entry) =>
      entry.params.input
        .filter((item) => item.type === "text")
        .map((item) => item.text)
        .join("\n"),
    );
const assertRejected = (reply) => {
  assert.equal(reply.accepted, false, JSON.stringify(reply));
  assert.ok(reply.error);
};

function senderMarker(value, expected, text, serverId) {
  const boundary = text + "\n\n";
  assert.ok(value.startsWith(boundary), JSON.stringify(value));
  assert.equal(value.split("<paseo-message ").length, 2);
  const shape = /^<paseo-message((?: [a-z-]+="[^"<>]*")+)\/>$/;
  const tag = value.slice(boundary.length).match(shape);
  assert.ok(tag, value);
  const pairs = [...tag[1].matchAll(/([a-z-]+)="([^"]*)"/g)];
  const attributes = Object.fromEntries(
    pairs.map(([, key, data]) => [key, data]),
  );
  assert.equal(pairs.length, Object.keys(attributes).length);
  assert.equal(attributes.kind, "agent-message");
  assert.equal(attributes["message-id"], expected.id);
  assert.equal(attributes["source-agent-id"], expected.sender.agentId);
  assert.equal(
    attributes["source-agent-title"],
    "Sender &lt;A&gt; &amp; &quot;Review&quot;",
  );
  if (attributes["source-server-id"] != null)
    assert.equal(attributes["source-server-id"], serverId);
  assert.equal(attributes.length, String(text.length));
}

try {
  const before = start();
  const workspace = cli("workspace", "create", cwd);
  let owner = await connect();
  const legacy = await connect(false);
  const passwordClient = await connect(true, true);
  const create = async (title) => {
    const { agent, error } = await owner.rpc("agent.create.request", {
      workspaceId: workspace.id,
      config: { provider: "codex", cwd, title },
    });
    assert.equal(error, null);
    return agent;
  };
  const source = await create('Sender <A> & "Review"');
  const target = await create("Recipient");
  assert.deepEqual(
    new Set(cli("agent", "list").map((agent) => agent.id)),
    new Set([source.id, target.id]),
  );

  const send = (wire, fields) =>
    wire.rpc("send_agent_message_request", { agentId: target.id, ...fields });
  const queued = async () => {
    const r = await owner.rpc("agent.queue.sync.request", {
      args: { agentId: target.id },
    });
    assert.equal(r.error, null);
    return r.snapshot.items
      .map(({ value }) => value)
      .filter((row) => row.state === "queued");
  };
  const sendArgs = {
    messageId: randomUUID(),
    text: "Queued attributed message",
    sourceAgentId: source.id,
    sourceAgentServerId: before.serverId,
    activeTurnBehavior: "queue",
  };
  for (const fields of [
    { sourceAgentId: "agt_" + randomUUID().replaceAll("-", "") },
    { sourceAgentId: "malformed sender id" },
    { sourceAgentServerId: "srv_alternate" },
  ]) {
    assertRejected(
      await send(owner, { ...sendArgs, messageId: randomUUID(), ...fields }),
    );
  }
  assertRejected(await send(passwordClient, { ...sendArgs, messageId: randomUUID() }));
  assert.deepEqual(await queued(), []);
  assert.deepEqual(prompts(), []);

  cli("send", target.id, held);
  await until(
    () =>
      cli("logs", target.id).some(
        (row) => row.data.text === "Fixture is holding this turn",
      ),
    "Recipient turn did not start",
  );
  const accepted = await send(owner, sendArgs);
  assert.equal(accepted.accepted, true, JSON.stringify(accepted));
  assert.equal(accepted.deliveryStatus, "queued");
  assert.equal(accepted.messageId, sendArgs.messageId);
  assert.equal((await send(owner, sendArgs)).messageId, sendArgs.messageId);
  assertRejected(await send(owner, { ...sendArgs, sourceAgentId: target.id }));

  const legacyArgs = {
    ...sendArgs,
    messageId: randomUUID(),
    activeTurnBehavior: "steer",
    text: "Legacy steer must queue",
  };
  const legacyReply = await send(legacy, legacyArgs);
  assert.equal(legacyReply.accepted, true, JSON.stringify(legacyReply));
  const check = (row, message, held) => {
    assert.equal(row.id, message.messageId);
    assert.equal(row.text, message.text);
    assert.equal(row.held, held);
    assert.equal(row.sender.kind, "agent_message");
    assert.equal(row.sender.agentId, source.id);
    assert.equal(row.sender.title, source.title);
    if (row.sender.serverId != null)
      assert.equal(row.sender.serverId, before.serverId);
  };
  const rows = await queued();
  assert.equal(rows.length, 2);
  check(rows[0], sendArgs, false);
  check(rows[1], legacyArgs, false);
  assert.ok(!native().some((event) => event.method === "turn/steer"));
  assert.equal(
    (
      await owner.rpc("agent.queue.withdraw.request", {
        agentId: target.id,
        messageId: legacyArgs.messageId,
      })
    ).withdrawn,
    true,
  );
  await owner.rpc("cancel_agent_request", { agentId: target.id });
  cli("wait", target.id);

  const edited = { ...sendArgs, text: "Edited attributed message" };
  const [stored] = cli("queue", "list", target.id);
  assert.equal(stored.sender.agentId, source.id);
  cli("queue", "edit", target.id, stored.id, edited.text);
  check((await queued())[0], edited, true);
  await stop();
  const after = start();
  assert.equal(after.serverId, before.serverId);
  owner = await connect();
  const restored = await queued();
  assert.equal(restored.length, 1);
  check(restored[0], edited, true);
  assert.deepEqual(prompts(), [held]);

  const promotion = await owner.rpc("agent.queue.promote.request", {
    agentId: target.id,
    messageId: edited.messageId,
    activeTurnBehavior: "steer",
  });
  assert.equal(promotion.promoted, true, JSON.stringify(promotion));
  assert.equal(cli("wait", target.id).status, "idle");
  assert.deepEqual(await queued(), []);
  assert.equal(prompts().length, 2);
  senderMarker(prompts()[1], restored[0], edited.text, before.serverId);

  const plain = "Plain follow-up without a sender";
  cli("send", target.id, plain);
  assert.equal(cli("wait", target.id).status, "idle");
  assert.equal(prompts().length, 3);
  assert.equal(prompts()[2], plain);
  assert.deepEqual(
    cli("logs", target.id)
      .filter((event) => event.kind === "user_message")
      .map((event) => event.data.text),
    [held, edited.text, plain],
  );
  const timelineId = owner.request("fetch_agent_timeline_request", {
    agentId: target.id,
    direction: "tail",
    limit: 100,
  });
  const timeline = await owner.reply("fetch_agent_timeline_response", timelineId);
  const attributed = timeline.entries.find(({ item }) => item.callId === edited.messageId)?.item;
  assert.deepEqual(attributed?.agentMessage, {
    event: "message",
    sender: { id: source.id, title: source.title },
    text: edited.text,
  });
  cli("send", target.id, held);
  await until(
    () => cli("logs", target.id).filter(
      (row) => row.data.text === "Fixture is holding this turn",
    ).length === 2,
    "The second recipient turn did not start",
  );
  const steer = {
    sourceAgentId: source.id,
    messageId: randomUUID(),
    text: "Use the revised plan",
  };
  const applied = await send(owner, steer);
  assert.equal(applied.accepted, true, JSON.stringify(applied));
  assert.equal(cli("wait", target.id).status, "idle");
  assert.equal((await send(owner, steer)).accepted, true);
  const steerCalls = native().filter(({ method }) => method === "turn/steer");
  assert.equal(steerCalls.length, 1);
  senderMarker(steerCalls[0].params.input[0].text,
    { ...restored[0], id: steer.messageId }, steer.text, after.serverId);
  const delivered = cli("logs", target.id).filter(
    ({ data }) => data.clientMessageId === steer.messageId,
  );
  assert.equal(delivered.length, 1);
  assert.equal(delivered[0].data.steered, true);
  assert.equal(delivered[0].data.sender.agentId, source.id);
  assert.deepEqual(await queued(), []);
  cli("send", source.id, "handoff " + [source.id, target.id, after.serverId, workspace.id].join(" "));
  assert.equal(cli("wait", source.id).status, "idle");
  assert.equal(cli("wait", target.id).status, "idle");
  const handoff = cli("logs", target.id).filter(
    ({ kind, data }) => kind === "user_message" && data.text === "Sent from inside the provider",
  );
  assert.equal(handoff.length, 1);
  assert.equal(handoff[0].data.sender.agentId, source.id);
  senderMarker(prompts().at(-1), { ...restored[0], id: handoff[0].data.clientMessageId },
    handoff[0].data.text, after.serverId);
  const withMode = {
    messageId: randomUUID(),
    text: "Run this turn in review mode",
    sessionMode: "review",
  };
  const count = prompts().length;
  assert.equal((await send(owner, { ...withMode, sessionMode: "missing" })).accepted, false);
  assert.equal(prompts().length, count);
  assert.equal((await send(owner, withMode)).accepted, true);
  assert.equal(cli("wait", target.id).status, "idle");
  assert.equal(cli("agent", "inspect", target.id).modeId, "review");
  assert.equal((await send(owner, withMode)).accepted, true);
  assert.deepEqual(prompts().slice(count), [withMode.text]);
  console.log(
    "PASS: sender attribution, legacy queueing, held edit recovery, native steer and provider CLI handoff.",
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
