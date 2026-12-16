import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";

const scripts = process.env.PILSNER_WORKSPACE_SCRIPTS ?? dirname(fileURLToPath(import.meta.url));
const workspace = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspace)("ws");
const { WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound } =
  await import(new URL("./packages/protocol/dist/messages.js", workspace));
const { deriveTerminalActivityStatusBucket: bucket } =
  await import(new URL("./packages/protocol/dist/terminal-activity.js", workspace));
const terminalChild = fileURLToPath(new URL("./test-support/terminal-activity-pty.py", import.meta.url));

const terminals = "list_terminals_request";
const watchTerminals = "subscribe_terminals_request";
const watchEvents = "session.events.set_subscription.request";
const workspaces = "fetch_workspaces_request";
const clear = "workspace.clear_attention.request";
const attention = "terminal_attention_required";
const terminalInput = (terminalId, data) => ({
  type: "terminal_input", terminalId, message: { type: "input", data },
});
const focus = (focusedTerminalId) => ({
  type: "client_heartbeat", deviceType: "web", focusedAgentId: null,
  focusedTerminalId, lastActivityAt: new Date().toISOString(), appVisible: true,
});
const session = (message) => ({ type: "session", message });
const reasonOf = (activity) => activity?.attentionReason ?? null;

function checkCodec() {
  const requestId = "terminal-activity";
  const workspaceId = "workspace";
  const terminalId = "terminal";
  const cwd = "/fixture";
  const messages = [
    { type: watchTerminals, workspaceId, requestId },
    { type: watchEvents, requestId, events: [attention], notifications: false },
    { type: clear, requestId, workspaceId },
    terminalInput(terminalId, "\x03"),
    focus(terminalId),
  ];
  for (const message of messages) assert.deepEqual(inbound.parse(session(message)).message, message);

  for (const [state, attentionReason, status] of [
    ["working", null, "running"], ["idle", "finished", "attention"], ["idle", "needs_input", "needs_input"],
  ]) {
    const activity = { state, attentionReason, changedAt: 123 };
    const message = { type: "terminals_changed", payload: {
      workspaceId, terminals: [{ id: terminalId, name: "Fixture", cwd, workspaceId, activity }],
    } };
    assert.deepEqual(outbound.parse(session(message)).message, message);
    assert.equal(bucket(activity), status);
  }

  for (const reason of ["needs_input", "finished"]) {
    const message = { type: attention, payload: {
      terminalId, cwd, workspaceId, reason, title: "Attention", body: "Fixture", shouldNotify: false,
    } };
    assert.deepEqual(outbound.parse(session(message)).message, message);
    assert.equal(outbound.safeParse(session({
      ...message, payload: { ...message.payload, shouldNotify: "false" },
    })).success, false);
  }
}

checkCodec();
if (process.argv[2] === "--codec-only") {
  console.log("PASS: frozen terminal activity, focus and attention codecs");
} else {
  assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
  await run(resolve(process.argv[2]));
}

async function until(fn, label) {
  const deadline = Date.now() + 8000;
  while (Date.now() < deadline) {
    const result = await fn();
    if (result) return result;
    await delay(15);
  }
  throw new Error("Timed out waiting for " + label);
}

async function run(binary) {
  const root = mkdtempSync(join(tmpdir(), "pilsner-terminal-activity-"));
  const home = join(root, "home");
  const cwd = join(root, "project");
  const endpoint = join(home, "runtime/endpoint.json");
  const sockets = new Set();
  const terminalIds = new Set();
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    env: { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir() },
    encoding: "utf8", timeout: 20_000,
  }));

  async function connect(clientId, legacy = false) {
    const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
    assert.match(listen, /^127\.0\.0\.1:\d+$/);
    const ws = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
    sockets.add(ws);
    const inbox = [];
    let socketError;
    ws.on("error", (error) => { socketError = error; });
    ws.on("message", (data, binary) => {
      if (!binary) inbox.push(JSON.parse(data.toString()));
    });
    await once(ws, "open");
    const sendRaw = (value) => ws.send(JSON.stringify(inbound.parse(value)));
    const send = (message) => sendRaw(session(message));
    const take = (fn, label) => until(() => {
      if (socketError) throw socketError;
      const index = inbox.findIndex(({ message }) => fn(message));
      if (index !== -1) return outbound.parse(inbox.splice(index, 1)[0]).message;
      assert.equal(ws.readyState, WebSocket.OPEN, "Fixture connection closed");
    }, label);
    sendRaw({
      type: "hello", clientId, clientType: "cli", protocolVersion: 1,
      capabilities: legacy ? {} : { owned_subscriptions: true, explicit_event_subscriptions: true },
      auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8") },
    });
    await take((message) => message?.type === "status" && message.payload.status === "server_info", "server handshake");
    const rpc = async (type, fields = {}, expected = type.replace(/request$/, "response")) => {
      const requestId = randomUUID();
      send({ type, ...fields, requestId });
      const reply = await take((message) => message?.payload?.requestId === requestId, type);
      assert.equal(reply.type, expected, JSON.stringify(reply));
      return reply.payload;
    };
    return { inbox, rpc, send, take };
  }

  let actor;
  try {
    mkdirSync(home, { mode: 0o700 });
    mkdirSync(cwd, { mode: 0o700 });
    writeFileSync(join(home, "config.json"), JSON.stringify({
      listen: "127.0.0.1:0",
      providers: Object.fromEntries(
        ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [id, { disabled: true }])
      ),
    }), { mode: 0o600 });
    cli("daemon", "start");

    const clientId = randomUUID();
    actor = await connect(clientId);
    const receiver = await connect(clientId);
    const legacyA = await connect(randomUUID(), true);
    const legacyB = await connect(randomUUID(), true);

    const makeWorkspace = async (title) => {
      const { workspace: row, error } = await actor.rpc("workspace.create.request", {
        source: { kind: "directory", path: cwd }, title,
      });
      assert.equal(error, null);
      return row.id;
    };
    const a = await makeWorkspace("Terminal workspace A");
    const b = await makeWorkspace("Terminal workspace B");
    assert.notEqual(a, b);

    async function makeTerminal(workspaceId, name) {
      const control = join(root, name);
      mkdirSync(control, { mode: 0o700 });
      const { terminal, error } = await actor.rpc("create_terminal_request", {
        workspaceId, cwd, name,
        command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
        args: ["-B", terminalChild, control],
      });
      assert.equal(error, null);
      assert.equal(terminal.workspaceId, workspaceId);
      assert.equal(terminal.cwd, cwd);
      assert.equal(terminal.activity ?? null, null);
      terminalIds.add(terminal.id);
      const ready = join(control, "ready");
      await until(() => existsSync(ready), "real PTY child " + name);
      assert.deepEqual(JSON.parse(readFileSync(ready, "utf8")), { terminalId: terminal.id });
      let counter = 0;
      const report = async (state, extra = {}, expected = 204) => {
        const index = counter++;
        const path = join(control, "request-" + index);
        const response = join(control, "response-" + index);
        writeFileSync(path + ".tmp", JSON.stringify({ state, ...extra }), { mode: 0o600 });
        renameSync(path + ".tmp", path);
        await until(() => existsSync(response), "PTY activity report " + name + " " + state);
        assert.deepEqual(JSON.parse(readFileSync(response, "utf8")), { status: expected });
      };
      return { id: terminal.id, workspaceId, name, report };
    }

    const first = await makeTerminal(a, "Fixture A");
    const second = await makeTerminal(b, "Fixture B");
    const subscription = await receiver.rpc(watchEvents, { events: [attention], notifications: false });
    assert.ok(subscription.subscriptionId);
    const { subscriptionId: workspacesSub } = await receiver.rpc(workspaces, { filter: { cwd }, subscribe: {} });
    assert.ok(workspacesSub);
    const watch = (wire, workspaceId) => wire.rpc(watchTerminals, { workspaceId }, "terminals_changed");
    const { subscriptionId: terminalSub } = await watch(receiver, a);
    assert.ok(terminalSub);
    await watch(actor, a);
    await watch(legacyA, a);
    await watch(legacyB, b);

    const read = async (terminal, wire = actor) => {
      const { terminals: rows } = await wire.rpc(terminals, { workspaceId: terminal.workspaceId });
      assert.deepEqual(rows.map(({ id }) => id), [terminal.id]);
      return rows[0].activity ?? null;
    };
    const activity = async (terminal, state, reason = null) => {
      const value = await until(async () => {
        const current = await read(terminal);
        return (current?.state ?? null) === state && reasonOf(current) === reason ? { current } : undefined;
      }, terminal.name + " state " + state + "/" + reason);
      if (state !== null) assert.ok(Number.isFinite(value.current.changedAt));
      return value.current;
    };
    const workspaceStatuses = async (aStatus, bStatus) => {
      await until(async () => {
        const { entries } = await actor.rpc(workspaces, { filter: { cwd } });
        const statuses = Object.fromEntries(entries.map(({ id, status }) => [id, status]));
        return entries.length === 2 && statuses[a] === aStatus && statuses[b] === bStatus;
      }, "workspace statuses " + aStatus + "/" + bStatus);
    };
    const workspaceChanged = (id, status) => receiver.take((message) =>
      message?.type === "workspace_update" && message.payload.subscriptionId === workspacesSub &&
      message.payload.workspace?.id === id && message.payload.workspace.status === status,
    "workspace update " + id + " " + status);
    const takeAttention = async (wire, terminal, reason, expectedSubscription) => {
      const { payload } = await wire.take((message) =>
        message?.type === attention && message.payload.terminalId === terminal.id, terminal.name + " " + reason);
      assert.equal(payload.workspaceId, terminal.workspaceId);
      assert.equal(payload.cwd, cwd);
      assert.equal(payload.reason, reason);
      assert.equal(payload.title, reason === "finished" ? "Terminal finished" : "Terminal needs input");
      assert.equal(payload.body, terminal.name);
      assert.equal(typeof payload.shouldNotify, "boolean");
      if (expectedSubscription) {
        assert.equal(payload.subscriptionId, expectedSubscription);
        assert.equal(payload.shouldNotify, false);
      }
    };
    const delivered = async (terminal, reason) => {
      await takeAttention(receiver, terminal, reason, subscription.subscriptionId);
      await takeAttention(terminal === first ? legacyA : legacyB, terminal, reason);
    };
    const quiet = async () => {
      for (const [wire, terminal] of [[actor, first], [receiver, first], [legacyA, first], [legacyB, second]]) {
        await read(terminal, wire);
        assert.ok(!wire.inbox.some(({ message }) => message?.type === attention), "Unexpected terminal attention event");
      }
    };
    const clearWorkspace = async (workspaceId) => {
      const result = { workspaceId, clearedAgentIds: [], success: true, error: null };
      const { requestId: _, ...payload } = await actor.rpc(clear, { workspaceId });
      assert.deepEqual(payload, { ...result, results: [result] });
    };

    await workspaceStatuses("done", "done");
    await first.report("running", { token: "wrong" }, 403);
    await first.report("running", { terminalId: second.id }, 403);
    await first.report("unknown", {}, 400);
    assert.equal(await read(first), null);
    assert.equal(await read(second), null);

    await first.report("running");
    const working = await activity(first, "working");
    await workspaceChanged(a, "running");
    await workspaceStatuses("running", "done");
    const { payload: changed } = await receiver.take((message) =>
      message?.type === "terminals_changed" && message.payload.subscriptionId === terminalSub &&
      message.payload.terminals.some(({ id, activity }) => id === first.id && activity?.state === "working"),
    "owned terminals_changed with activity");
    assert.equal(changed.workspaceId, a);
    assert.deepEqual(changed.terminals[0].activity, working);
    await first.report("running");
    assert.deepEqual(await activity(first, "working"), working);
    assert.equal((await actor.rpc("subscribe_terminal_request", { terminalId: first.id, restore: { mode: "live" } })).error, null);

    actor.send(terminalInput(first.id, "text\x03"));
    assert.deepEqual(await read(first), working);
    for (const input of ["\x03", "\x1b"]) {
      actor.send(terminalInput(first.id, input));
      await activity(first, null);
      await workspaceStatuses("done", "done");
      await first.report("running");
      await activity(first, "working");
    }
    await quiet();

    await first.report("idle");
    const finished = await activity(first, "idle", "finished");
    await delivered(first, "finished");
    await workspaceChanged(a, "attention");
    await workspaceStatuses("attention", "done");
    await first.report("idle");
    assert.deepEqual(await activity(first, "idle", "finished"), finished);
    await quiet();

    await second.report("running");
    await activity(second, "working");
    await second.report("idle");
    await activity(second, "idle", "finished");
    await delivered(second, "finished");
    await workspaceStatuses("attention", "attention");
    await clearWorkspace(a);
    await activity(first, "idle");
    await workspaceStatuses("done", "attention");
    await quiet();

    await second.report("needs-input");
    const needsInput = await activity(second, "idle", "needs_input");
    await delivered(second, "needs_input");
    await workspaceChanged(b, "needs_input");
    await workspaceStatuses("done", "needs_input");
    await clearWorkspace(b);
    assert.deepEqual(await activity(second, "idle", "needs_input"), needsInput);
    await workspaceStatuses("done", "needs_input");
    await quiet();

    receiver.send(focus(second.id));
    await activity(second, "idle");
    await workspaceChanged(b, "done");
    await workspaceStatuses("done", "done");
    await quiet();

    await first.report("running");
    await activity(first, "working");
    await first.report("idle");
    const beforeRestart = await activity(first, "idle", "finished");
    await delivered(first, "finished");
    await workspaceStatuses("attention", "done");
    for (const ws of sockets) ws.terminate();
    sockets.clear();
    cli("daemon", "restart");
    actor = await connect(clientId);
    const subscribed = await actor.rpc(watchEvents, { events: [attention], notifications: false });
    assert.ok(subscribed.subscriptionId);
    assert.deepEqual(await read(first), beforeRestart);
    await workspaceStatuses("attention", "done");
    assert.ok(!actor.inbox.some(({ message }) => message?.type === attention),
      "Reattaching to a finished terminal must not replay its notification");
    await clearWorkspace(a);
    await workspaceStatuses("done", "done");
    await first.report("needs-input");
    await takeAttention(actor, first, "needs_input", subscribed.subscriptionId);
    await workspaceStatuses("needs_input", "done");
    console.log("PASS: controlled PTY reports, scoped terminal attention, workspace rollups, dismissal and daemon reattachment");
  } finally {
    try {
      if (actor) {
        for (const terminalId of terminalIds) {
          await actor.rpc("kill_terminal_request", { terminalId });
        }
      }
    } finally {
      for (const ws of sockets) ws.terminate();
      try {
        if (existsSync(endpoint)) {
          cli("daemon", "stop");
          await until(() => !existsSync(endpoint), "daemon shutdown");
        }
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    }
  }
}
