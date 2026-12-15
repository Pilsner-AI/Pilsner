import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  existsSync,
  realpathSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve, sep } from "node:path";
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
const { decodeFileTransferFrame, encodeFileTransferFrame, FileTransferOpcode } =
  await import(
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
const modifiedAt = "2026-12-01T00:00:00.000Z";
const password = randomUUID();
const root = mkdtempSync(join(tmpdir(), "pilsner-upload-preview-"));
const home = join(root, "home");
const cwd = join(root, "project");
const journal = join(root, "native.jsonl");
const endpoint = join(home, "runtime/endpoint.json");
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
        args: ["-B", fixture, journal, "unused hold prompt", png],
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

async function connect(asPassword = false) {
  const ws = new WebSocket("ws://" + listen + "/ws");
  sockets.add(ws);
  const inbox = [];
  const frames = [];
  ws.on("message", (data, binary) => {
    if (binary) {
      const frame = decodeFileTransferFrame(data);
      if (frame) frames.push(frame);
    } else inbox.push(JSON.parse(data.toString()));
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
      binary_chunking_v1: true,
      owned_subscriptions: true,
      explicit_event_subscriptions: true,
    },
    auth: asPassword
      ? { kind: "password", password }
      : {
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
    framesFor: (id) => frames.filter((frame) => frame.requestId === id),
    async rpc(type, args) {
      const requestId = randomUUID();
      request(type, args, requestId);
      return reply(type.replace(/request$/, "response"), requestId);
    },
    binary: (frame) => ws.send(encodeFileTransferFrame(frame)),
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

async function upload(wire, name) {
  const transfer = announce(wire, { fileName: name });
  begin(wire, transfer);
  chunk(wire, transfer.id, bytes);
  end(wire, transfer.id);
  const { file, error } = await receipt(wire, transfer.id);
  assert.equal(error, null);
  assert.equal(file.fileName, name);
  assert.equal(file.mimeType, "image/png");
  assert.equal(file.size, bytes.length);
  return file;
}

async function read(wire, path, allowed) {
  const id = randomUUID();
  wire.request(
    "file_explorer_request",
    { cwd, path, mode: "file", acceptBinary: true, maxBytes: bytes.length },
    id,
  );
  const result = await wire.reply("file_explorer_response", id);
  assert.equal(result.mode, "file");
  if (!allowed) {
    assert.ok(result.error, "Unexpected file read for " + path);
    assert.equal(result.file, null);
    // A second round trip drains frames sent before the denial.
    await wire.rpc("fetch_workspaces_request", {});
    assert.deepEqual(wire.framesFor(id), []);
    return;
  }
  assert.equal(result.error, null, JSON.stringify(result));
  assert.equal(
    result.file,
    null,
    "Binary transfer must not duplicate image in JSON",
  );
  const [header, ...rest] = await until(() => {
    const frames = wire.framesFor(id);
    return frames.at(-1)?.opcode === FileTransferOpcode.FileEnd
      ? frames
      : undefined;
  }, "Binary file read did not finish");
  const footer = rest.pop();
  assert.equal(header.opcode, FileTransferOpcode.FileBegin);
  assert.equal(header.metadata.mime, "image/png");
  assert.equal(header.metadata.size, bytes.length);
  assert.equal(header.metadata.encoding, "binary");
  assert.equal(header.metadata.fileName, "fixture-preview.png");
  assert.ok(Number.isFinite(Date.parse(header.metadata.modifiedAt)));
  assert.ok(
    rest.length > 0 &&
      rest.every((frame) => frame.opcode === FileTransferOpcode.FileChunk),
  );
  assert.equal(footer.payload.length, 0);
  assert.deepEqual(
    Buffer.concat(rest.map((frame) => Buffer.from(frame.payload))),
    bytes,
  );
}

try {
  const before = start();
  const workspace = cli("workspace", "create", cwd);
  const owner = await connect();
  const original = await upload(owner, "fixture-preview.png");
  const alternate = await connect(true);
  const foreign = await upload(alternate, "separate-authority.png");
  const prompt = "Remember this uploaded thumbnail";
  const created = await owner.rpc("agent.create.request", {
    config: { provider: "codex", cwd },
    workspaceId: workspace.id,
    initialPrompt: prompt,
    attachments: [{ ...original, role: "image" }],
  });
  assert.equal(created.error, null, JSON.stringify(created));
  const agentId = created.agent.id;
  assert.equal(cli("wait", agentId).status, "idle");
  await stop();

  const after = start();
  assert.equal(after.serverId, before.serverId);
  const reconnected = await connect();
  const passwordConnection = await connect(true);
  const timeline = await reconnected.rpc("fetch_agent_timeline_request", {
    agentId,
  });
  const first = timeline.entries.find(
    ({ item }) => item.type === "user_message" && item.text === prompt,
  );
  const { type, ...canonical } = original;
  assert.deepEqual(first?.item.images, [canonical]);
  assert.equal(type, "uploaded_file");

  await read(reconnected, canonical.path, true);
  await read(reconnected, join(dirname(canonical.path), ".upload.json"), false);
  await read(
    reconnected,
    dirname(canonical.path) + "/../../config.json",
    false,
  );
  await read(reconnected, foreign.path, false);
  await read(passwordConnection, canonical.path, false);
  await read(reconnected, canonical.path, true);

  const checkedPath = realpathSync(canonical.path);
  assert.ok(
    checkedPath.startsWith(realpathSync(home) + sep),
    "Only mutate the fixture upload",
  );
  const changed = Buffer.from(bytes);
  changed[changed.length - 1] ^= 1;
  writeFileSync(checkedPath, changed);
  await read(reconnected, canonical.path, false);
  console.log(
    "PASS: uploaded image timeline survives restart, binary preview matches, and private or changed files are refused.",
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
