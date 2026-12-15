import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const binary = resolve(process.argv[2]);
const { connection } = await import(
  process.env.PILSNER_WORKSPACE_SCRIPTS
    ? pathToFileURL(
        resolve(
          process.env.PILSNER_WORKSPACE_SCRIPTS,
          "test-support/queue-contract.mjs",
        ),
      ).href
    : "./test-support/queue-contract.mjs"
);
const fixture = fileURLToPath(
  new URL("./test-support/attachment-provider.py", import.meta.url),
);
const root = mkdtempSync(join(tmpdir(), "pilsner-attachment-contract-"));
const home = join(root, "home");
const cwd = join(root, "project");
const journal = join(root, "native.jsonl");
const endpoint = join(home, "runtime/endpoint.json");
const heldPrompt = "Hold this ordinary turn";
const thread = "attachment-fixture-thread";
// A complete 1 x 1 RGB PNG, including valid chunk checksums.
const png = {
  mimeType: "image/png",
  data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC",
};
const expectedImage = Buffer.from(png.data, "base64");
const expectedSha256 = createHash("sha256").update(expectedImage).digest("hex");
const missingFile = join(root, "does-not-exist.png");
const forgedFile = join(root, "forged-upload.png");
const malformed = { ...png, data: "not a Base64 image!" };
const wrongBytes = {
  ...png,
  data: Buffer.from("plaintext").toString("base64"),
};
const upload = {
  type: "uploaded_file",
  id: "fixture-file",
  fileName: "forged-upload.png",
  mimeType: "image/png",
  size: expectedImage.length,
  path: forgedFile,
  role: "image",
};
const text = (value, contextKind) => ({
  type: "text",
  mimeType: "text/plain",
  text: value,
  contextKind,
});
const history = text("fixture-chat-history-37", "chat_history");
const note = text("fixture-text-context-52");
const issue = {
  type: "forge_issue",
  mimeType: "application/paseo-forge-issue",
  forge: "github",
  number: 27,
  title: "fixture-forge-title-27",
  body: "fixture-forge-body-27",
  url: "https://fixture.invalid/org/project/issues/27",
};

mkdirSync(home, { mode: 0o700 });
mkdirSync(cwd, { mode: 0o700 });
writeFileSync(forgedFile, expectedImage, { mode: 0o600 });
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
        args: ["-B", fixture, journal, heldPrompt, png.data],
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
    ? readFileSync(journal, "utf8")
        .trim()
        .split("\n")
        .filter(Boolean)
        .map(JSON.parse)
    : [];
const turns = () => calls().filter(({ method }) => method === "turn/start");
let socket,
  started = false;

async function start() {
  const server = cli("daemon", "start");
  started = true;
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  socket = await connection(listen, {
    type: "hello",
    protocolVersion: 1,
    clientId: randomUUID(),
    clientType: "cli",
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  return server;
}

async function stop() {
  socket?.close();
  socket = undefined;
  if (!started) return;
  cli("daemon", "stop");
  const deadline = Date.now() + 10_000;
  while (existsSync(endpoint) && Date.now() < deadline) await delay(20);
  assert.ok(!existsSync(endpoint), "Fixture daemon did not stop");
  started = false;
}

function rejected(reply, why) {
  assert.ok(reply.error, JSON.stringify(reply));
  assert.match(reply.error, why);
  assert.notEqual(reply.accepted, true);
}

const imagePaths = () =>
  turns().flatMap((turn) => turn.images.map((image) => image.path));

function assertNoImageLeak(value) {
  const encoded = JSON.stringify(value);
  for (const secret of [png.data, forgedFile, missingFile, ...imagePaths()]) {
    assert.ok(
      !encoded.includes(secret),
      "An image or host file path escaped into the client projection",
    );
  }
}

async function richInput(turn, prompt, markers, hasImage = true) {
  assert.equal(turn.params.threadId, thread);
  const input = turn.params.input;
  const images = input.filter(({ type }) => type === "localImage");
  if (hasImage) {
    assert.equal(images.length, 1);
    const { path } = images[0];
    assert.equal(input.at(-1).type, "localImage");
    assert.deepEqual(turn.images, [
      {
        path,
        size: expectedImage.length,
        mode: 0o600,
        parentMode: 0o700,
        sha256: expectedSha256,
      },
    ]);
    const deadline = Date.now() + 8_000;
    while (existsSync(path)) {
      assert.ok(
        Date.now() < deadline,
        "Native image file remained after its provider exited",
      );
      await delay(20);
    }
  } else {
    assert.deepEqual(images, []);
    assert.deepEqual(turn.images, []);
  }
  const context = input
    .filter(({ type }) => type === "text")
    .map(({ text }) => text)
    .join("\n");
  let next = 0;
  for (const marker of markers) {
    assert.equal(context.split(marker).length, 2, context);
    const at = context.indexOf(marker, next);
    assert.ok(at >= next, JSON.stringify({ marker, context }));
    next = at + marker.length;
  }
  if (prompt) assert.equal(context.split(prompt).length, 2, context);
  return context;
}

try {
  const before = await start();
  const workspace = cli("workspace", "create", cwd);
  const create = {
    idempotencyKey: randomUUID(),
    clientMessageId: randomUUID(),
    workspaceId: workspace.id,
    config: { provider: "codex", cwd },
    initialPrompt: "Open the rich fixture",
    attachments: [history, note, issue],
    images: [png],
  };
  const createAgent = (data) => socket.rpc("agent.create.request", data);
  rejected(
    await createAgent({
      ...create,
      idempotencyKey: randomUUID(),
      images: [malformed],
    }),
    /image|base64/i,
  );
  assert.deepEqual(cli("agent", "list"), []);
  assert.deepEqual(turns(), []);

  const created = await createAgent(create);
  assert.equal(created.error, null, JSON.stringify(created));
  const agentId = created.agent.id;
  assert.equal(cli("wait", agentId).status, "idle");
  assert.equal(cli("agent", "inspect", agentId).sessionId, thread);
  assert.equal(turns().length, 1);
  await richInput(turns()[0], create.initialPrompt, [
    history.text,
    note.text,
    issue.title,
    issue.body,
  ]);
  assert.equal((await createAgent(create)).agent.id, agentId);
  rejected(
    await createAgent({
      ...create,
      attachments: [text("different history"), note, issue],
    }),
    /conflict|operation key|different/i,
  );
  assert.equal(turns().length, 1);

  const sync = () =>
    socket.rpc("agent.queue.sync.request", { args: { agentId } });
  const send = (request) =>
    socket.rpc("send_agent_message_request", { agentId, ...request });
  const queuedText = text("fixture-queued-context-91");
  const queued = {
    messageId: randomUUID(),
    text: "Run the held rich fixture",
    activeTurnBehavior: "steer",
    attachments: [queuedText],
    images: [png],
  };
  const invalidMessage = {
    ...queued,
    messageId: randomUUID(),
    activeTurnBehavior: "queue",
  };
  rejected(
    await send({ ...invalidMessage, images: [wrongBytes] }),
    /image|png/i,
  );
  rejected(
    await send({ ...invalidMessage, images: [], attachments: [upload] }),
    /unsupported|upload|attachment/i,
  );
  rejected(
    await send({
      ...invalidMessage,
      images: [{ ...png, mimeType: "image/svg+xml" }],
    }),
    /mime|image|type/i,
  );
  rejected(
    await send({
      ...invalidMessage,
      images: [],
      attachments: [{ ...upload, path: missingFile }],
    }),
    /unsupported|upload|attachment|file/i,
  );
  assert.deepEqual(readFileSync(forgedFile), expectedImage);
  assert.deepEqual((await sync()).snapshot.items, []);
  assert.equal(turns().length, 1);

  cli("send", agentId, heldPrompt);
  const deadline = Date.now() + 8_000;
  while (
    !cli("logs", agentId).some(
      (event) => event.data.text === "Fixture is holding this turn",
    )
  ) {
    assert.ok(Date.now() < deadline, "Synthetic long turn never started");
    await delay(20);
  }
  const admission = await send(queued);
  assert.equal(admission.accepted, true, JSON.stringify(admission));
  assert.equal(admission.deliveryStatus, "queued");
  assert.equal(admission.messageId, queued.messageId);
  assert.equal((await send(queued)).messageId, admission.messageId);
  rejected(
    await send({ ...queued, attachments: [text("changed queued context")] }),
    /conflict|operation key|different/i,
  );
  assert.ok(!calls().some((event) => event.method === "turn/steer"));
  assert.equal(turns().length, 2);

  const queuedView = async (held) => {
    const response = await sync();
    assert.equal(response.error, null);
    assertNoImageLeak(response);
    const pending = response.snapshot.items
      .map(({ value }) => value)
      .filter((row) => row.state === "queued");
    assert.equal(pending.length, 1, JSON.stringify(pending));
    assert.equal(pending[0].id, queued.messageId);
    assert.equal(pending[0].held, held);
    assert.equal(pending[0].text, queued.text);
    assert.deepEqual(
      pending[0].attachments,
      [queuedText].map(({ contextKind, ...attachment }) => attachment),
    );
  };
  await queuedView(false);
  await socket.rpc("cancel_agent_request", { agentId });
  cli("wait", agentId);
  await queuedView(true);
  assert.ok(calls().some((event) => event.method === "turn/interrupt"));
  await stop();

  const after = await start();
  assert.equal(after.serverId, before.serverId);
  assert.equal(cli("agent", "inspect", agentId).sessionId, thread);
  await queuedView(true);
  assert.equal((await send(queued)).messageId, queued.messageId);
  await queuedView(true);
  assert.equal(turns().length, 2);
  const promotion = await socket.rpc("agent.queue.promote.request", {
    agentId,
    messageId: queued.messageId,
    activeTurnBehavior: "steer",
  });
  assert.equal(promotion.promoted, true, JSON.stringify(promotion));
  assert.equal(cli("wait", agentId).status, "idle");
  assert.deepEqual((await sync()).snapshot.items, []);
  assert.equal(turns().length, 3);
  await richInput(turns()[2], queued.text, [queuedText.text]);

  const imageOnly = await send({
    messageId: randomUUID(),
    text: "",
    images: [png],
  });
  assert.equal(imageOnly.accepted, true, JSON.stringify(imageOnly));
  assert.equal(cli("wait", agentId).status, "idle");
  assert.equal(turns().length, 4);
  assert.equal((await richInput(turns()[3], "", [])).trim(), "");

  const contextOnly = text("fixture-context-only-71");
  const contextAdmission = await send({
    messageId: randomUUID(),
    text: "",
    attachments: [contextOnly],
  });
  assert.equal(
    contextAdmission.accepted,
    true,
    JSON.stringify(contextAdmission),
  );
  assert.equal(cli("wait", agentId).status, "idle");
  assert.equal(turns().length, 5);
  await richInput(turns()[4], "", [contextOnly.text], false);

  const ordinary = "One ordinary follow-up without attachments";
  cli("send", agentId, ordinary);
  assert.equal(cli("wait", agentId).status, "idle");
  assert.equal(turns().length, 6);
  const ordinaryInput = turns()[5].params.input;
  assert.deepEqual(
    ordinaryInput.map(({ type, text }) => ({ type, text })),
    [{ type: "text", text: ordinary }],
  );
  assert.equal(
    calls().filter((event) => event.method === "thread/start").length,
    1,
  );
  assert.ok(
    calls().some(
      (event) =>
        event.method === "thread/resume" && event.params.threadId === thread,
    ),
  );
  const logs = cli("logs", agentId);
  assertNoImageLeak(logs);
  for (const item of [
    history.text,
    note.text,
    issue.body,
    queuedText.text,
    contextOnly.text,
  ]) {
    assert.ok(
      !JSON.stringify(logs).includes(item),
      "Provider-only context escaped into CLI logs",
    );
  }
  const prompts = logs
    .filter((event) => event.kind === "user_message")
    .map((event) => event.data.text);
  assert.deepEqual(prompts, [
    create.initialPrompt,
    heldPrompt,
    queued.text,
    "",
    "",
    ordinary,
  ]);
  console.log(
    "PASS: pinned rich creation, no native steer, held attachment restart/promotion, validation and receipt conflict.",
  );
} catch (error) {
  console.error(
    "Fixture native calls:",
    JSON.stringify(calls()).slice(0, 8000),
  );
  throw error;
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
