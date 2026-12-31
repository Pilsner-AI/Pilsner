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
  new URL("./test-support/switch-provider.py", import.meta.url)
);
const root = mkdtempSync(join(tmpdir(), "pilsner-provider-switch-"));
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
        ["claude", "copilot", "omp", "opencode"].map((id) => [
          id,
          { disabled: true },
        ])
      ),
      pi: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, "pi", root],
        probe: false,
      },
      codex: {
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", fixture, "codex", root],
        probe: false,
      },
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

async function connect(markers = true) {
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
      "Pinned codec refused frame: " + JSON.stringify(frame)
    );
    return parsed.data.message;
  };
  const reply = async (type, id) => {
    const message = await take(
      (frame) => frame?.payload?.requestId === id,
      "Timed out waiting for " + type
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
      ...(markers ? { timeline_provider_switches: true } : {}),
      owned_subscriptions: true,
      explicit_event_subscriptions: true,
      all_providers: true,
    },
    auth: {
      kind: "localCredential",
      token: readFileSync(join(home, "runtime/local-credential"), "utf8"),
    },
  });
  const hello = await take(
    (frame) => frame?.type === "status",
    "No server handshake"
  );
  assert.equal(hello.payload.features.providerSwitching, true);
  assert.equal(hello.payload.features.providerSwitchOrigin, true);
  return {
    request,
    reply,
    take,
    seenMarker: () =>
      inbox.some(
        (frame) =>
          frame.message?.payload?.event?.item?.type === "provider_switch"
      ),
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

const calls = () =>
  readFileSync(journal, "utf8").trim().split("\n").map(JSON.parse);
const nativePrompts = () => calls().filter((row) => row.method === "prompt");
const fixtures = {
  initial: "Original Codex conversation",
  toPi: "Continue this conversation in Pi",
  followPi: "Plain Pi follow-up",
  hold: "Hold Pi before switching",
  toCodex: "Bring the thread back to Codex",
  followCodex: "Plain Codex follow-up",
  sameCodex: "Keep the current Codex session",
};

function handoff(row, provider, prompt, prior, budget) {
  assert.equal(row.provider, provider);
  assert.equal(row.prompt.split(prompt).length, 2);
  const summaries = [
    ...row.prompt.matchAll(
      /<chat-history-summary>([\s\S]*?)<\/chat-history-summary>/g
    ),
  ];
  assert.equal(summaries.length, 1, row.prompt);
  assert.ok(summaries[0][0].length <= budget + 512);
  const body = summaries[0][1];
  // The provisional conversation title can equal the first prompt.
  const transcript = body
    .split("\n")
    .filter((line) => /^\[(User|Assistant)\] /.test(line));
  for (const text of prior) {
    assert.equal(
      transcript.filter((line) => line.endsWith("] " + text)).length,
      1,
      body
    );
  }
  assert.doesNotMatch(body, /raw-tool-|private-reasoning-sentinel/);
}

try {
  const initialHost = start();
  const workspaceId = cli("workspace", "create", cwd).id;
  const agent = cli("run", "--workspace", workspaceId, fixtures.initial);
  const id = agent.id;
  let wire = await connect();
  const legacy = await connect(false);
  const subscribe = (client) =>
    client.rpc("agent.timeline.set_subscription.request", { agentIds: [id] });
  const subscriptions = await Promise.all([subscribe(wire), subscribe(legacy)]);
  const timeline = (args = {}) =>
    wire.rpc("fetch_agent_timeline_request", { agentId: id, ...args });
  const directory = async () =>
    (await wire.rpc("fetch_agents_request", { scope: "active" })).entries
      .map(({ agent }) => agent)
      .find((agent) => agent.id === id);
  const queued = async () =>
    (
      await wire.rpc("agent.queue.sync.request", { args: { agentId: id } })
    ).snapshot.items
      .map(({ value }) => value)
      .filter((value) => value.state === "queued");
  const change = (request) =>
    wire.rpc("agent.provider.switch.request", { agentId: id, ...request });
  const segment = async (from, to, count) => {
    const view = await timeline();
    assert.equal(view.error, null);
    const marks = view.entries.filter(
      ({ item }) => item.type === "provider_switch"
    );
    assert.equal(marks.length, count);
    const mark = marks.at(-1);
    assert.equal(mark.item.fromProvider, from);
    assert.equal(mark.item.toProvider, to);
    assert.ok(mark.seqStart > 0);
    assert.equal(mark.seqEnd, mark.seqStart);
    assert.equal(view.activeSegmentStartSeq, mark.seqStart);
    assert.deepEqual(mark.sourceSeqRanges, [
      { startSeq: mark.seqStart, endSeq: mark.seqEnd },
    ]);
    assert.ok(mark.item.context.includedItems > 0);
    assert.ok(mark.item.context.budgetChars > 0);
    assert.ok(mark.item.context.charCount <= mark.item.context.budgetChars);
    return mark.item;
  };
  assert.equal(agent.provider, "codex");
  assert.equal((await timeline()).activeSegmentStartSeq ?? 0, 0);

  const piSwitch = {
    provider: "pi",
    expectedOrigin: { provider: "codex", cwd, workspaceId },
    messageId: randomUUID(),
    text: fixtures.toPi,
  };
  for (const stale of [{ provider: "pi" }, { cwd: join(cwd, "other") }, { workspaceId: "other" }]) {
    const refused = await change({
      ...piSwitch, messageId: randomUUID(), expectedOrigin: { ...piSwitch.expectedOrigin, ...stale },
    });
    assert.equal(refused.accepted, false);
    assert.match(refused.error, /review the draft/);
    assert.deepEqual(await queued(), []);
    assert.equal(nativePrompts().length, 1);
  }
  const first = await change(piSwitch);
  assert.equal(first.accepted, true, JSON.stringify(first));
  assert.equal(cli("wait", id).status, "idle");
  assert.equal((await directory()).provider, "pi");
  assert.deepEqual(await queued(), []);
  const piMarker = await segment("codex", "pi", 1);
  const stream = (client, subscription, type) =>
    client.take(
      (m) =>
        m?.type === "agent_stream" &&
        m.payload.subscriptionId === subscription.subscriptionId &&
        m.payload.event.item?.type === type,
      "No live " + type
    );
  const liveMarker = await stream(wire, subscriptions[0], "provider_switch");
  assert.equal(liveMarker.payload.event.provider, "pi");
  assert.deepEqual(liveMarker.payload.event.item, piMarker);
  const oldPrompt = await stream(legacy, subscriptions[1], "user_message");
  assert.equal(oldPrompt.payload.event.provider, "pi");
  assert.equal(oldPrompt.payload.event.item.text, fixtures.toPi);
  assert.equal(legacy.seenMarker(), false);
  const oldHistory = await legacy.rpc("fetch_agent_timeline_request", {
    agentId: id,
  });
  assert.equal(
    oldHistory.entries.some((e) => e.item.type === "provider_switch"),
    false
  );
  assert.deepEqual(
    oldHistory.entries
      .filter((e) => e.item.type === "user_message")
      .map((e) => e.provider),
    ["codex", "pi"]
  );
  legacy.close();
  assert.equal(piMarker.fromSessionId, agent.sessionId);
  const [original, piFirst] = nativePrompts();
  assert.equal(original.provider, "codex");
  assert.equal(original.session, agent.sessionId);
  assert.notEqual(piFirst.session, original.session);
  handoff(
    piFirst,
    "pi",
    fixtures.toPi,
    [fixtures.initial, "Codex fixture answer"],
    piMarker.context.budgetChars
  );
  assert.equal((await change(piSwitch)).accepted, true);
  assert.equal(
    (await change({ ...piSwitch, text: "Changed replay" })).accepted,
    false
  );
  assert.equal(nativePrompts().length, 2);
  await segment("codex", "pi", 1);

  cli("send", id, fixtures.followPi);
  assert.equal(cli("wait", id).status, "idle");
  assert.deepEqual(nativePrompts()[2], {
    provider: "pi",
    method: "prompt",
    session: piFirst.session,
    prompt: fixtures.followPi,
  });

  cli("send", id, fixtures.hold);
  await until(
    () =>
      cli("logs", id).some((row) => row.data.text === "Pi fixture is holding"),
    "Pi turn never started"
  );
  const busy = await change({
    provider: "codex",
    messageId: randomUUID(),
    text: "Busy direct switch must be rejected",
  });
  assert.equal(busy.accepted, false, JSON.stringify(busy));
  assert.ok(busy.error);
  assert.deepEqual(await queued(), []);
  assert.equal((await directory()).provider, "pi");
  assert.equal(nativePrompts().length, 4);
  await segment("codex", "pi", 1);

  const back = {
    provider: "codex",
    messageId: randomUUID(),
    text: fixtures.toCodex,
    activeTurnBehavior: "queue",
  };
  const admission = await change(back);
  assert.equal(admission.accepted, true, JSON.stringify(admission));
  assert.equal(admission.deliveryStatus, "queued");
  assert.equal(admission.messageId, back.messageId);
  const checkHeld = async (held) => {
    const rows = await queued();
    assert.equal(rows.length, 1);
    assert.equal(rows[0].id, back.messageId);
    assert.equal(rows[0].text, back.text);
    assert.equal(rows[0].providerSwitch.provider, "codex");
    assert.equal(rows[0].held, held);
    assert.equal((await directory()).provider, "pi");
  };
  await checkHeld(false);
  cli("agent", "stop", id);
  cli("wait", id);
  await checkHeld(true);
  await stop();
  assert.equal(start().serverId, initialHost.serverId);
  wire = await connect();
  await checkHeld(true);
  assert.equal((await change(back)).messageId, back.messageId);
  await checkHeld(true);
  assert.equal(nativePrompts().length, 4);
  const moved = await wire.rpc("agent.queue.promote.request", {
    agentId: id,
    messageId: back.messageId,
    activeTurnBehavior: "steer",
  });
  assert.equal(moved.promoted, true, JSON.stringify(moved));
  assert.equal(cli("wait", id).status, "idle");
  assert.deepEqual(await queued(), []);
  assert.equal((await directory()).provider, "codex");
  const codexMarker = await segment("pi", "codex", 2);
  assert.equal(codexMarker.fromSessionId, piFirst.session);
  const resumed = nativePrompts()[4];
  assert.notEqual(resumed.session, original.session);
  assert.notEqual(resumed.session, piFirst.session);
  handoff(
    resumed,
    "codex",
    fixtures.toCodex,
    [fixtures.followPi],
    codexMarker.context.budgetChars
  );

  cli("send", id, fixtures.followCodex);
  assert.equal(cli("wait", id).status, "idle");
  assert.deepEqual(nativePrompts()[5], {
    provider: "codex",
    method: "prompt",
    session: resumed.session,
    prompt: fixtures.followCodex,
  });
  const refused = await change({
    provider: "claude",
    messageId: randomUUID(),
    text: "Never invoke a disabled target",
  });
  assert.equal(refused.accepted, false, JSON.stringify(refused));
  assert.ok(refused.error);
  assert.equal(nativePrompts().length, 6);
  assert.deepEqual(await queued(), []);
  assert.equal((await directory()).provider, "codex");

  const userText = (await timeline()).entries
    .filter(({ item }) => item.type === "user_message")
    .map(({ item }) => item.text);
  assert.deepEqual(userText, Object.values(fixtures).slice(0, -1));

  const beforeSameProvider = (await timeline()).activeSegmentStartSeq;
  const same = await change({
    provider: "codex",
    messageId: randomUUID(),
    text: fixtures.sameCodex,
  });
  assert.equal(same.accepted, true, JSON.stringify(same));
  assert.equal(cli("wait", id).status, "idle");
  assert.deepEqual(nativePrompts()[6], {
    provider: "codex",
    method: "prompt",
    session: resumed.session,
    prompt: fixtures.sameCodex,
  });
  assert.equal(cli("agent", "inspect", id).sessionId, resumed.session);
  assert.equal(
    calls().filter(({ method }) => method === "thread/start").length,
    2
  );
  await segment("pi", "codex", 2);
  assert.equal((await timeline()).activeSegmentStartSeq, beforeSameProvider);

  const pages = [];
  let cursor;
  for (let i = 0; i < 50; i++) {
    const page = await timeline({
      direction: cursor ? "before" : "tail",
      ...(cursor ? { cursor } : {}),
      limit: 2,
      projection: "canonical",
    });
    assert.equal(page.error, null);
    assert.equal(page.activeSegmentStartSeq, beforeSameProvider);
    if (cursor && page.endCursor) assert.ok(page.endCursor.seq < cursor.seq);
    pages.unshift(page.entries);
    if (!page.hasOlder) break;
    assert.ok(page.startCursor);
    cursor = page.startCursor;
    assert.ok(i < 49, "Timeline pagination did not finish");
  }
  assert.ok(pages.length > 1);
  const entries = pages.flat();
  assert.equal(
    new Set(entries.map((entry) => entry.seqStart)).size,
    entries.length
  );
  assert.deepEqual(
    entries
      .filter(({ item }) => item.type === "user_message")
      .map(({ item, provider }) => [item.text, provider]),
    [
      [fixtures.initial, "codex"],
      [fixtures.toPi, "pi"],
      [fixtures.followPi, "pi"],
      [fixtures.hold, "pi"],
      [fixtures.toCodex, "codex"],
      [fixtures.followCodex, "codex"],
      [fixtures.sameCodex, "codex"],
    ]
  );
  assert.ok(
    entries.some(
      ({ item, provider, seqEnd }) =>
        item.type === "assistant_message" &&
        item.text === "Pi fixture answer" &&
        provider === "pi" &&
        seqEnd < beforeSameProvider
    )
  );
  assert.equal(
    entries.filter(({ item }) => item.type === "provider_switch").length,
    2
  );
  console.log(
    "PASS: pinned provider handoffs, native session boundaries, held switch restart, and replay/refusal."
  );
} finally {
  await stop();
  rmSync(root, { recursive: true, force: true });
}
