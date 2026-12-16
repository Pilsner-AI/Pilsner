import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { attentionLifecycle, checkLifecycleCodec } from "./test-support/attention-lifecycle.mjs";

const scripts = process.env.PILSNER_WORKSPACE_SCRIPTS ?? dirname(fileURLToPath(import.meta.url));
const workspace = pathToFileURL(resolve(scripts, "../package.json"));
const { WebSocket } = createRequire(workspace)("ws");
const { WSInboundMessageSchema: inbound, WSOutboundMessageSchema: outbound } =
  await import(new URL("./packages/protocol/dist/messages.js", workspace));

const MARK = "workspace.mark_unread.request";
const CLEAR = "workspace.clear_attention.request";
const AGENT_CLEAR = "clear_agent_attention";
const AGENT_LIST = "fetch_agents_request";
const WORKSPACE_LIST = "fetch_workspaces_request";
const responseType = (type) => type === AGENT_CLEAR
  ? "clear_agent_attention_response"
  : type.replace(/request$/, "response");
const session = (message) => ({ type: "session", message });
const missing = (id) => "Workspace not found: " + id;
const noReadAgent = (id) => "Workspace has no read agent to mark unread: " + id;

const markResult = (workspaceId, markedAgentId, error = null) => ({
  workspaceId, markedAgentId, success: error === null, error,
});
const clearResult = (workspaceId, clearedAgentIds, error = null) => ({
  workspaceId, clearedAgentIds, success: error === null, error,
});
const batchResult = (workspaceId, results) => ({
  workspaceId,
  clearedAgentIds: results.flatMap((row) => row.clearedAgentIds),
  results,
  success: results.every((row) => row.success),
  error: results.flatMap((row) => row.error === null ? [] : [row.error]).join("; ") || null,
});

function checkCodec() {
  const requestId = "attention-fixture";
  for (const message of [
    { type: MARK, workspaceId: "a", requestId },
    { type: CLEAR, workspaceId: "a", requestId },
    { type: CLEAR, workspaceId: ["a", "missing", "b"], requestId },
    { type: AGENT_CLEAR, agentId: "a" },
    { type: AGENT_CLEAR, agentId: ["a", "b"], requestId },
  ]) {
    assert.deepEqual(inbound.parse(session(message)).message, message);
  }
  for (const message of [
    { type: MARK, workspaceId: ["a"], requestId },
    { type: MARK, workspaceId: "a" },
    { type: CLEAR, workspaceId: ["a", 1], requestId },
    { type: CLEAR, workspaceId: "a" },
    { type: AGENT_CLEAR, agentId: null, requestId },
  ]) {
    assert.equal(inbound.safeParse(session(message)).success, false);
  }
  for (const [type, fields] of [
    [MARK, markResult("a", "first")],
    [MARK, markResult("a", null, noReadAgent("a"))],
    [MARK, markResult("missing", null, missing("missing"))],
    [CLEAR, batchResult("a", [clearResult("a", ["first"])])],
    [CLEAR, batchResult(["a", "missing"], [
      clearResult("a", ["first"]), clearResult("missing", [], missing("missing")),
    ])],
    [AGENT_CLEAR, { agentId: ["first"], agents: [] }],
  ]) {
    const message = { type: responseType(type), payload: { requestId, ...fields } };
    assert.deepEqual(outbound.parse(session(message)).message, message);
  }
  for (const [type, fields] of [
    [MARK, { workspaceId: "a", success: false, error: null }],
    [CLEAR, { workspaceId: ["a"], clearedAgentIds: [], success: true, error: null }],
    [AGENT_CLEAR, { agentId: "first" }],
  ]) {
    const message = { type: responseType(type), payload: { requestId, ...fields } };
    assert.equal(outbound.safeParse(session(message)).success, false);
  }
}

checkCodec();
checkLifecycleCodec(inbound, outbound);
if (process.argv[2] === "--codec-only") {
  console.log("PASS: frozen workspace and agent attention codecs");
} else {
  assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
  const binary = resolve(process.argv[2]);
  if (process.argv[3] !== "--automatic-only") await run(binary);
  await run(binary, true);
}

async function run(binary, automatic = false) {
  const fixture = mkdtempSync(join(tmpdir(), "pilsner-workspace-attention-"));
  const home = join(fixture, "home");
  const cwd = join(fixture, "project");
  const endpoint = join(home, "runtime/endpoint.json");
  const sockets = new Set();
  const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    env: { HOME: home, PATH: "/usr/bin:/bin", TMPDIR: tmpdir() },
    encoding: "utf8",
    timeout: 20_000,
  }));

  async function connect({
    clientId = randomUUID(),
    capabilities = { owned_subscriptions: true, explicit_event_subscriptions: true },
  } = {}) {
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
    const send = (frame) => ws.send(JSON.stringify(inbound.parse(frame)));
    const take = async (predicate, label) => {
      const deadline = Date.now() + 8000;
      while (Date.now() < deadline) {
        if (socketError) throw socketError;
        const index = inbox.findIndex(({ message }) => predicate(message));
        if (index !== -1) return outbound.parse(inbox.splice(index, 1)[0]).message;
        assert.equal(ws.readyState, WebSocket.OPEN, "Host closed the fixture socket");
        await delay(10);
      }
      throw new Error("Missing " + label + "; inbox: " + inbox.map((frame) => frame.message?.type).join(", "));
    };
    send({
      type: "hello",
      protocolVersion: 1,
      clientId,
      clientType: "cli",
      capabilities,
      auth: { kind: "localCredential", token: readFileSync(join(home, "runtime/local-credential"), "utf8") },
    });
    await take((message) => message?.type === "status" && message.payload.status === "server_info", "handshake");
    return {
      inbox, send, take,
      rpc: async (type, fields = {}) => {
        const requestId = randomUUID();
        send(session({ type, ...fields, requestId }));
        const reply = await take((message) => message?.payload?.requestId === requestId, type);
        assert.equal(reply.type, responseType(type), JSON.stringify(reply));
        const { requestId: echoed, ...payload } = reply.payload;
        assert.equal(echoed, requestId);
        return payload;
      },
    };
  }

  async function stop() {
    for (const ws of sockets) ws.terminate();
    sockets.clear();
    if (!existsSync(endpoint)) return;
    cli("daemon", "stop");
    const deadline = Date.now() + 5000;
    while (existsSync(endpoint) && Date.now() < deadline) await delay(50);
    assert.ok(!existsSync(endpoint), "Fixture daemon did not stop");
  }

  try {
    mkdirSync(home, { mode: 0o700 });
    mkdirSync(cwd, { mode: 0o700 });
    writeFileSync(join(home, "config.json"), JSON.stringify({
      listen: "127.0.0.1:0",
      providers: {
        ...Object.fromEntries(
          ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [id, { disabled: true }])
        ),
        ...(automatic ? {
          codex: {
            command: process.env.PILSNER_TEST_PYTHON ?? "/usr/bin/python3",
            args: ["-B", fileURLToPath(new URL("./test-support/finish-provider.py", import.meta.url)), fixture],
            probe: false,
          },
        } : {}),
      },
    }), { mode: 0o600 });
    const { serverId } = cli("daemon", "start");
    if (automatic) {
      await attentionLifecycle({
        connect, cli, cwd,
        openGate: (name) => writeFileSync(join(fixture, name), ""),
        restart: async () => {
          await stop();
          assert.equal(cli("daemon", "start").serverId, serverId);
          return connect();
        },
      });
      return;
    }
    let actor = await connect();
    async function create(title) {
      const { workspace: row, error } = await actor.rpc("workspace.create.request", {
        source: { kind: "directory", path: cwd },
        title,
      });
      assert.equal(error, null);
      const { agent, error: agentError } = await actor.rpc("agent.create.request", {
        workspaceId: row.id,
        config: { provider: "codex", cwd, title: title + " agent" },
      });
      assert.equal(agentError, null);
      assert.equal(agent.workspaceId, row.id);
      assert.equal(agent.status, "idle");
      return [row, agent];
    }

    const [first, firstAgent] = await create("First workspace");
    const [other, otherAgent] = await create("Sibling workspace");
    assert.notEqual(first.id, other.id);
    assert.equal(first.projectId, other.projectId);
    assert.equal(first.workspaceDirectory, other.workspaceDirectory);
    assert.equal(firstAgent.cwd, otherAgent.cwd);

    const assertAgent = (agent, expected, unread) => {
      assert.equal(agent.id, expected.id);
      assert.equal(agent.workspaceId, expected.workspaceId);
      assert.equal(agent.status, "idle");
      assert.equal(agent.requiresAttention ?? false, unread);
      assert.equal(agent.attentionReason ?? null, unread ? "finished" : null);
      if (unread) assert.ok(Number.isFinite(Date.parse(agent.attentionTimestamp)));
      else assert.equal(agent.attentionTimestamp ?? null, null);
    };
    const listUnread = (wire, fields = {}) => wire.rpc(AGENT_LIST, {
      scope: "active", filter: { cwd, requiresAttention: true }, ...fields,
    });
    const project = async (firstUnread, otherUnread) => {
      const { entries: agents } = await actor.rpc(AGENT_LIST, { scope: "active", filter: { cwd } });
      assert.equal(agents.length, 2);
      const { entries: workspaces } = await actor.rpc(WORKSPACE_LIST, { filter: { cwd } });
      assert.equal(workspaces.length, 2);
      const { entries: unreadAgents } = await listUnread(actor);
      assert.deepEqual(unreadAgents.map(({ agent }) => agent.id).sort(), [
        ...(firstUnread ? [firstAgent.id] : []), ...(otherUnread ? [otherAgent.id] : []),
      ].sort());
      for (const [row, agent, unread] of [[first, firstAgent, firstUnread], [other, otherAgent, otherUnread]]) {
        assertAgent(agents.find(({ agent: snapshot }) => snapshot.id === agent.id)?.agent, agent, unread);
        assert.equal(workspaces.find(({ id }) => id === row.id)?.status, unread ? "attention" : "done");
      }
    };

    const observer = await connect();
    const { subscriptionId, entries } = await listUnread(observer, { subscribe: {} });
    assert.ok(subscriptionId);
    assert.deepEqual(entries, []);
    const attentionChange = async (kind, agent) => {
      const { payload } = await observer.take((message) => {
        if (message?.type !== "agent_update") return false;
        const payload = message.payload;
        return payload.subscriptionId === subscriptionId && payload.kind === kind &&
          (payload.agent?.id ?? payload.agentId) === agent.id;
      }, kind + " for the attention filter");
      if (kind === "upsert") assertAgent(payload.agent, agent, true);
    };

    const absent = randomUUID();
    const alsoAbsent = randomUUID();
    const mark = (workspaceId) => actor.rpc(MARK, { workspaceId });
    const clear = (workspaceId) => actor.rpc(CLEAR, { workspaceId });
    await project(false, false);
    assert.deepEqual(await mark(absent), markResult(absent, null, missing(absent)));
    assert.deepEqual(await mark(first.id), markResult(first.id, firstAgent.id));
    await attentionChange("upsert", firstAgent);
    assert.deepEqual(await mark(first.id), markResult(first.id, null, noReadAgent(first.id)));
    await project(true, false);
    assert.deepEqual(await mark(other.id), markResult(other.id, otherAgent.id));
    await attentionChange("upsert", otherAgent);
    await project(true, true);

    const mixed = [absent, first.id, alsoAbsent];
    assert.deepEqual(await clear(mixed), batchResult(mixed, [
      clearResult(absent, [], missing(absent)),
      clearResult(first.id, [firstAgent.id]),
      clearResult(alsoAbsent, [], missing(alsoAbsent)),
    ]));
    await attentionChange("remove", firstAgent);
    assert.deepEqual(await clear(first.id), batchResult(first.id, [clearResult(first.id, [])]));
    await project(false, true);

    // The legacy request validates the entire list before clearing any agent.
    // The next request on the same socket is a barrier for the unacknowledged failure.
    const invalidLegacy = randomUUID();
    actor.send(session({ type: AGENT_CLEAR, agentId: [otherAgent.id, absent], requestId: invalidLegacy }));
    await project(false, true);
    assert.ok(!actor.inbox.some(({ message }) => message?.payload?.requestId === invalidLegacy));

    await stop();
    assert.equal(cli("daemon", "start").serverId, serverId);
    actor = await connect();
    await project(false, true);

    // Stored-only agents are cleared but do not appear in the legacy snapshot list.
    assert.deepEqual(await actor.rpc(AGENT_CLEAR, { agentId: [otherAgent.id] }), {
      agentId: [otherAgent.id],
      agents: [],
    });
    await project(false, false);
    await stop();
    assert.equal(cli("daemon", "start").serverId, serverId);
    actor = await connect();
    await project(false, false);

    console.log("PASS: pinned workspace unread and clear, scoped attention filters, legacy clear, and restart persistence");
  } finally {
    try {
      await stop();
    } finally {
      rmSync(fixture, { recursive: true, force: true });
    }
  }
}
