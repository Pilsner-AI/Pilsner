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
const { encodeFileTransferFrame, FileTransferOpcode } = await import(
  new URL(
    "./packages/protocol/dist/binary-frames/file-transfer.js",
    workspacePackage,
  )
);
const fixture = fileURLToPath(
  new URL("./test-support/attachment-provider.py", import.meta.url),
);

const png =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const bytes = Buffer.from(png, "base64");
const limit = 5 * 1024 * 1024;
const modifiedAt = "2026-12-01T00:00:00.000Z";
const held = "Hold this turn while the uploaded image waits";
const root = mkdtempSync(join(tmpdir(), "pilsner-upload-contract-"));
const home = join(root, "home");
const cwd = join(root, "project");
const journal = join(root, "native.jsonl");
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
        args: ["-B", fixture, journal, held, png],
        probe: false,
      },
    },
  }),
  { mode: 0o600 },
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    }),
  );
const calls = () =>
  existsSync(journal)
    ? readFileSync(journal, "utf8").trim().split("\n").map(JSON.parse)
    : [];
const turns = () => calls().filter((call) => call.method === "turn/start");
const sockets = new Set();
let started = false;
let listen;

async function until(read, label) {
  const deadline = Date.now() + 8_000;
  while (Date.now() < deadline) {
    const result = read();
    if (result) return result;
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
  for (const socket of sockets) socket.terminate();
  sockets.clear();
  if (!started) return;
  cli("daemon", "stop");
  await until(() => !existsSync(endpoint), "Fixture daemon did not stop");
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
  const take = async (predicate) => {
    const i = await until(
      () => {
        const index = inbox.findIndex((frame) => predicate(frame.message));
        return index < 0 ? undefined : [index];
      },
      "Timed out waiting for upload contract frame: " +
        inbox.map((frame) => frame.message?.type).join(", "),
    );
    return WSOutboundMessageSchema.parse(inbox.splice(i[0], 1)[0]).message;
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
  const info = await take((message) => message?.type === "status");
  assert.equal(info.payload.features.uploadedImageAttachments, true);
  const request = (type, args, requestId = randomUUID()) =>
    send({ type: "session", message: { type, requestId, ...args } });
  const reply = async (type, requestId) => {
    const response = await take(
      (message) => message?.payload?.requestId === requestId,
    );
    assert.equal(response.type, type, JSON.stringify(response));
    return response.payload;
  };
  return {
    request,
    reply,
    async rpc(type, args) {
      const requestId = randomUUID();
      request(type, args, requestId);
      return reply(type.replace(/request$/, "response"), requestId);
    },
    binary: (frame) => ws.send(encodeFileTransferFrame(frame)),
    repliesFor: (id) =>
      inbox.filter((message) => message.message?.payload?.requestId === id),
  };
}

function announce(wire, args = {}, id = randomUUID()) {
  const upload = {
    fileName: "fixture.png",
    mimeType: "image/png",
    size: bytes.length,
    modifiedAt,
    ...args,
  };
  wire.request("file.upload.request", upload, id);
  return { id, upload };
}

const begin = (wire, { id, upload }) =>
  wire.binary({
    opcode: FileTransferOpcode.FileBegin,
    requestId: id,
    metadata: {
      mime: upload.mimeType,
      size: upload.size,
      encoding: "binary",
      modifiedAt,
      fileName: upload.fileName,
    },
  });
const chunk = (wire, id, payload) =>
  wire.binary({ opcode: FileTransferOpcode.FileChunk, requestId: id, payload });
const end = (wire, id) =>
  wire.binary({ opcode: FileTransferOpcode.FileEnd, requestId: id });
const receipt = (wire, id) => wire.reply("file.upload.response", id);

function rejected(result) {
  assert.equal(result.file, null);
  assert.ok(result.error, JSON.stringify(result));
}

async function invalidTransfer(wire, decorate, stream) {
  const upload = announce(wire, decorate);
  stream?.(upload);
  rejected(await receipt(wire, upload.id));
}

async function uploadPng(owner, other) {
  const upload = announce(owner);
  begin(owner, upload);
  if (other) {
    // The foreign socket can guess the request ID but cannot submit bytes to the owner's upload.
    chunk(other, upload.id, Buffer.from("not the owner's bytes"));
    end(other, upload.id);
    await other.rpc("fetch_workspaces_request", {});
  }
  chunk(owner, upload.id, bytes.subarray(0, 8));
  const clientSentAt = Date.now();
  const pingId = randomUUID();
  owner.request("ping", { clientSentAt }, pingId);
  const pong = await owner.reply("pong", pingId);
  assert.equal(pong.clientSentAt, clientSentAt);
  assert.ok(pong.serverReceivedAt >= clientSentAt);
  assert.ok(pong.serverSentAt >= pong.serverReceivedAt);
  chunk(owner, upload.id, bytes.subarray(8));
  end(owner, upload.id);
  const result = await receipt(owner, upload.id);
  assert.equal(result.error, null, JSON.stringify(result));
  assert.equal(result.file.type, "uploaded_file");
  assert.equal(result.file.fileName, "fixture.png");
  assert.equal(result.file.mimeType, "image/png");
  assert.equal(result.file.size, bytes.length);
  assert.ok(result.file.id && result.file.path);
  if (other) {
    assert.ok(
      !other
        .repliesFor(upload.id)
        .some((frame) => frame.message?.payload?.file),
    );
  }
  return { ...result.file, role: "image" };
}

function hasImage(call, prompt) {
  assert.equal(call.params.threadId, "attachment-fixture-thread");
  assert.equal(
    call.params.input
      .filter((block) => block.type === "text")
      .map((block) => block.text)
      .join("\n"),
    prompt,
  );
  const [verified, ...more] = call.images;
  assert.ok(verified);
  assert.deepEqual(more, []);
  assert.equal(verified.size, bytes.length);
  assert.equal(verified.mode, 0o600);
}

try {
  const before = start();
  const workspace = cli("workspace", "create", cwd);
  const owner = await connect();
  const other = await connect();
  await invalidTransfer(owner, { mimeType: "image/svg+xml" });
  await invalidTransfer(owner, { size: limit + 1 });
  await invalidTransfer(owner, {}, (upload) => {
    begin(owner, upload);
    begin(owner, upload);
  });
  await invalidTransfer(owner, {}, (upload) => {
    begin(owner, upload);
    chunk(owner, upload.id, bytes.subarray(0, 8));
    end(owner, upload.id);
  });
  await invalidTransfer(owner, {}, (upload) => chunk(owner, upload.id, bytes));
  await invalidTransfer(owner, {}, (upload) => {
    begin(owner, upload);
    chunk(owner, upload.id, Buffer.alloc(bytes.length));
    end(owner, upload.id);
  });

  const file = await uploadPng(owner, other);
  const initial = "Use the uploaded fixture image";
  const make = {
    workspaceId: workspace.id,
    config: { provider: "codex", cwd },
    initialPrompt: initial,
    attachments: [file],
    idempotencyKey: randomUUID(),
  };
  const result = await owner.rpc("agent.create.request", make);
  assert.equal(result.error, null, JSON.stringify(result));
  const id = result.agent.id;
  assert.equal(cli("wait", id).status, "idle");
  assert.equal(turns().length, 1);
  hasImage(turns()[0], initial);

  const send = (wire, data) =>
    wire.rpc("send_agent_message_request", { agentId: id, ...data });
  for (const altered of [
    { id: "upload_" + randomUUID() },
    { path: join(root, "forged.png") },
    { size: file.size + 1 },
    { mimeType: "image/jpeg" },
    { fileName: "changed.png" },
  ]) {
    const reply = await send(owner, {
      messageId: randomUUID(),
      text: "reject altered receipt",
      activeTurnBehavior: "queue",
      attachments: [{ ...file, ...altered }],
    });
    assert.equal(reply.accepted, false, JSON.stringify(reply));
    assert.ok(reply.error);
  }
  assert.equal(turns().length, 1);

  const followFile = await uploadPng(owner);
  cli("send", id, held);
  await until(
    () =>
      cli("logs", id).some(
        (event) => event.data.text === "Fixture is holding this turn",
      ),
    "The long-lived fixture turn did not start",
  );
  const message = {
    messageId: randomUUID(),
    text: "Use the queued upload after restart",
    activeTurnBehavior: "queue",
    attachments: [followFile],
  };
  const queued = await send(owner, message);
  assert.equal(queued.accepted, true, JSON.stringify(queued));
  assert.equal(queued.deliveryStatus, "queued");
  assert.equal(queued.messageId, message.messageId);
  await owner.rpc("cancel_agent_request", { agentId: id });
  cli("wait", id);
  assert.equal(turns().length, 2);
  await stop();

  const after = start();
  assert.equal(after.serverId, before.serverId);
  const restored = await connect();
  const retry = await send(restored, message);
  assert.equal(retry.messageId, message.messageId);
  const snapshot = await restored.rpc("agent.queue.sync.request", {
    args: { agentId: id },
  });
  assert.equal(snapshot.error, null);
  assert.equal(snapshot.snapshot.items.length, 1);
  const [{ value }] = snapshot.snapshot.items;
  assert.equal(value.id, message.messageId);
  assert.equal(value.held, true);
  assert.equal(value.text, message.text);
  assert.equal(turns().length, 2);
  const promoted = await restored.rpc("agent.queue.promote.request", {
    agentId: id,
    messageId: message.messageId,
    activeTurnBehavior: "steer",
  });
  assert.equal(promoted.promoted, true, JSON.stringify(promoted));
  assert.equal(cli("wait", id).status, "idle");
  assert.equal(turns().length, 3);
  hasImage(turns()[2], message.text);
  assert.equal(
    cli("agent", "inspect", id).sessionId,
    "attachment-fixture-thread",
  );
  assert.deepEqual(
    (await restored.rpc("agent.queue.sync.request", { args: { agentId: id } }))
      .snapshot.items,
    [],
  );
  assert.deepEqual(
    cli("logs", id)
      .filter((event) => event.kind === "user_message")
      .map((event) => event.data.text),
    [initial, held, message.text],
  );
  console.log(
    "PASS: pinned binary uploads, socket isolation, rejected transfers and receipts, and held image after restart.",
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
