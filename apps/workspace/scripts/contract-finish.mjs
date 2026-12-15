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
  new URL("./test-support/finish-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-finish-"));
const home = join(root, "home");
const cwd = join(root, "project");
const endpoint = join(home, "runtime/endpoint.json");
mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    providers: {
      ...Object.fromEntries(
        ["claude", "copilot", "omp", "opencode", "pi"].map((id) => [
          id,
          { disabled: true },
        ]),
      ),
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, root],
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

async function connect() {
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
      owned_subscriptions: true,
      explicit_event_subscriptions: true,
    },
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  await take((frame) => frame?.type === "status", "No server handshake");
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

const waitRequest = "wait_for_finish_request";
const waitResponse = "wait_for_finish_response";
const wait = (wire, agentId, timeoutMs = 4_000) =>
  wire.rpc(waitRequest, { agentId, timeoutMs });
const snapshot = (wire, id) => wire.rpc("fetch_agent_request", { agentId: id });
const gate = (name) => writeFileSync(join(root, name), "");
const running = (id, name) =>
  until(
    () =>
      cli("logs", id).some(
        (row) => row.data.text === "Waiting at " + name + ". ",
      ),
    "Fixture did not reach " + name,
  );
const assertIdle = (reply, id, expected) => {
  assert.equal(reply.status, "idle", JSON.stringify(reply));
  assert.equal(reply.error, null);
  assert.equal(reply.final.id, id);
  assert.equal(reply.lastMessage, expected);
};
const assertMissing = (reply, pattern) => {
  assert.equal(reply.status, "error");
  assert.equal(reply.final, null);
  assert.equal(reply.lastMessage, null);
  assert.match(reply.error, pattern);
};

try {
  const previous = start();
  const workspace = cli("workspace", "create", cwd);
  let wire = await connect();
  const create = async (title) => {
    const { agent, error } = await wire.rpc("agent.create.request", {
      workspaceId: workspace.id,
      config: { provider: "codex", cwd, title },
    });
    assert.equal(error, null);
    return agent.id;
  };
  const first = await create("Exact finish title");
  cli("send", first, "First answer");
  assertIdle(await wait(wire, first), first, "First answer finished");
  cli("send", first, "Latest answer");
  assertIdle(
    await wait(wire, "Exact finish title"),
    first,
    "Latest answer finished",
  );
  const prefix = first.slice(0, 16);
  assertIdle(await wait(wire, prefix), first, "Latest answer finished");
  assertMissing(
    await wait(wire, "no-such-fixture-agent"),
    /not found|unknown/i,
  );
  await create("Ambiguous title");
  await create("Ambiguous title");
  assertMissing(await wait(wire, "Ambiguous title"), /ambig|multiple/i);

  cli("send", first, "gate:timeout");
  await running(first, "timeout");
  const timeout = wire.request(waitRequest, {
    agentId: first,
    timeoutMs: 1000,
  });
  assert.equal((await snapshot(wire, first)).agent.id, first);
  assert.equal(
    wire.pending(timeout),
    false,
    "Wait blocked another RPC on the same socket",
  );
  const expired = await wire.reply(waitResponse, timeout);
  assert.equal(expired.status, "timeout");
  assert.equal(expired.error, null);
  assert.equal(expired.lastMessage, null);
  assert.equal(expired.final.id, first);
  gate("timeout");
  assertIdle(
    await wait(wire, first),
    first,
    "Waiting at timeout. timeout finished",
  );

  cli("send", first, "gate:disconnect");
  await running(first, "disconnect");
  const abandoned = await connect();
  abandoned.request(waitRequest, { agentId: first, timeoutMs: 5_000 });
  assert.equal((await snapshot(abandoned, first)).agent.id, first);
  abandoned.close();
  cli("send", first, "gate:successor");
  const batch = wire.request(waitRequest, { agentId: first, timeoutMs: 8_000 });
  assert.equal((await snapshot(wire, first)).agent.id, first);
  gate("disconnect");
  await running(first, "successor");
  assert.equal(
    wire.pending(batch),
    false,
    "Wait ended at the boundary before the queued turn",
  );
  gate("successor");
  assertIdle(
    await wire.reply(waitResponse, batch),
    first,
    "Waiting at successor. successor finished",
  );

  cli("send", first, "Ask permission");
  const permission = await wait(wire, first);
  assert.equal(permission.status, "permission", JSON.stringify(permission));
  assert.equal(permission.final.id, first);
  const [pending] = cli("permission", "list", first);
  assert.ok(pending?.id);
  assert.equal(
    cli("permission", "resolve", first, pending.id, "deny").resolved,
    true,
  );
  assertIdle(await wait(wire, first), first, "Permission denied finished");

  cli("send", first, "Fail turn");
  const failure = await wait(wire, first);
  assert.equal(failure.status, "error", JSON.stringify(failure));
  assert.equal(failure.final.id, first);
  assert.match(failure.error, /fixture provider failure|failed/i);

  await stop();
  assert.equal(start().serverId, previous.serverId);
  wire = await connect();
  const persisted = await wait(wire, prefix);
  assert.equal(persisted.status, "error");
  assert.equal(persisted.final.id, first);
  assert.match(persisted.error, /failed|fixture provider failure/i);
  const durable = await create("Durable success");
  cli("send", durable, "Saved answer");
  assertIdle(await wait(wire, durable), durable, "Saved answer finished");
  await stop();
  assert.equal(start().serverId, previous.serverId);
  wire = await connect();
  assertIdle(
    await wait(wire, "Durable success"),
    durable,
    "Saved answer finished",
  );
  console.log(
    "PASS: pinned wait finish, timeout without socket blocking, queued continuation, permission, failure and restart.",
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
