import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, listen, cwd] = process.argv.slice(2);
const token = process.env.WIRE_FIXTURE_CREDENTIAL;
assert.ok(token && cwd);
assert.match(listen, /^127\.0\.0\.1:\d+$/);

const layer = (type, mimeType, data) => ({ type, mimeType, ...data });
const url = "https://example.invalid/fixture";
const line = { oldLineNumber: null, newLineNumber: 3, type: "add", content: "fixture diff line" };
const attachments = [
  layer("text", "text/plain", { text: "wire text attachment", contextKind: "chat_history", title: null }),
  layer("github_pr", "application/github-pr", { number: 6, title: "Legacy PR", url, headRefName: "test" }),
  layer("github_issue", "application/github-issue", { number: 7, title: "Legacy issue", url }),
  layer("forge_change_request", "application/paseo-forge-change-request", {
    forge: "gitlab", number: 8, title: "Forge change", url, baseRefName: "main",
  }),
  layer("forge_issue", "application/paseo-forge-issue", { number: 9, title: "Default forge issue", url }),
  layer("review", "application/paseo-review", { cwd, mode: "uncommitted", comments: [{
    filePath: "fixture-review.txt", side: "new", lineNumber: 3, body: "review context",
    context: { hunkHeader: "@@ -1 +3 @@", targetLine: line, lines: [line] },
  }] }),
];
const mcpServers = {
  "stdio-fixture": { type: "stdio", command: "/bin/false", args: ["fixture-argument"], env: { MARKER: "stdio" } },
  "http-fixture": { type: "http", url: "http://127.0.0.1:9/mcp", headers: { "X-Fixture": "http" } },
  "sse-fixture": { type: "sse", url: "http://127.0.0.1:9/events", headers: { "X-Fixture": "sse" } },
};

await withPinnedClients(deps, old, current, async (label, sdk, WebSocket) => {
  const socket = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
  const frames = [];
  let socketError;
  socket.on("error", error => { socketError = error; });
  socket.on("message", (raw, binary) => { if (!binary) frames.push(JSON.parse(raw.toString())); });

  function send(value) {
    const parsed = sdk.WSInboundMessageSchema.parse(value);
    socket.send(JSON.stringify(parsed));
    return parsed;
  }
  function inbound(type, fields) {
    return send({ type: "session", message: { type, ...fields } }).message;
  }
  async function read(predicate) {
    const until = Date.now() + 15_000;
    while (Date.now() < until) {
      if (socketError) throw socketError;
      assert.notEqual(socket.readyState, WebSocket.CLOSED, "Fixture transport closed");
      const index = frames.findIndex(predicate);
      if (index >= 0) return sdk.WSOutboundMessageSchema.parse(frames.splice(index, 1)[0]);
      await delay(10);
    }
    throw new Error("Missing correlated frame");
  }
  const message = (frame) => frame.message ?? {};
  async function call(type, fields, reply) {
    const requestId = randomUUID();
    inbound(type, { ...fields, requestId });
    const result = (await read(frame => message(frame).payload?.requestId === requestId)).message;
    assert.equal(result.type, reply);
    return result.payload;
  }
  const observe = agentId => call("agent.timeline.set_subscription.request",
    { agentIds: [agentId] }, "agent.timeline.set_subscription.response");
  async function complete(agentId, expected = "turn_completed") {
    const completed = frame => {
      const { type, payload } = message(frame);
      return type === "agent_stream" && payload.agentId === agentId &&
        ["turn_completed", "turn_failed"].includes(payload.event.type);
    };
    const { event } = (await read(completed)).message.payload;
    assert.equal(event.type, expected, JSON.stringify(event));
    return event;
  }

  try {
    await once(socket, "open");
    send({ type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "browser",
      auth: { kind: "localCredential", token } });
    await read(frame => message(frame).payload?.status === "server_info");
    // The pinned server accepts these recording hints as a no-op after login.
    // A barrier on the same socket fails if either hint produces a response.
    frames.length = 0;
    send({ type: "recording_state", isRecording: true });
    send({ type: "recording_state", isRecording: false });
    send({ type: "ping" });
    const barrier = await read(frame => frame.type === "pong" || message(frame).type === "rpc_error");
    assert.equal(barrier.type, "pong");
    assert.equal(frames.some(frame => frame.type === "recording_state"), false);
    console.log("PASS: frozen " + label + " recording hints are accepted without a reply");

    const { workspace } = await call("workspace.create.request",
      { source: { kind: "directory", path: cwd } }, "workspace.create.response");
    assert.ok(workspace?.id);
    const draftConfig = { provider: "codex", cwd, model: "options-fixture",
      providerOptions: { plan_mode: true, service_tier: "priority" } };
    const controls = await call("provider.controls.list.request", { draftConfig }, "provider.controls.list.response");
    assert.equal(controls.controls?.find(control => control.key === "plan_mode")?.type, "toggle", JSON.stringify(controls));
    const tier = controls.controls.find(control => control.key === "service_tier");
    assert.equal(tier?.type, "select");
    assert.ok(tier.choices.some(choice => choice.value === "priority"));
    const features = await call("list_provider_features_request", { draftConfig }, "list_provider_features_response");
    assert.deepEqual(features.features.map(({ type, id, value }) => [type, id, value]),
      [["select", "service_tier", "priority"], ["toggle", "plan_mode", true]]);
    console.log("PASS: frozen " + label + " native Codex controls and legacy feature payloads contain select and toggle");

    const created = await call("agent.create.request", {
      idempotencyKey: randomUUID(), workspaceId: workspace.id, config: { provider: "wire-acp", cwd, mcpServers },
      subscribe: false,
    }, "agent.create.response");
    assert.ok(created.agent?.id, JSON.stringify(created));
    const agentId = created.agent.id;
    await observe(agentId);
    const sendPrompt = (text, fields = {}) => call("send_agent_message_request", {
      agentId, text, messageId: randomUUID(), ...fields,
    }, "send_agent_message_response");
    assert.equal((await sendPrompt("qualify MCP transport")).accepted, true);
    await complete(agentId);
    console.log("PASS: frozen " + label + " stdio, HTTP and SSE session config reaches synthetic ACP launch");

    assert.equal((await sendPrompt("qualify attachments", { attachments })).accepted, true);
    await complete(agentId);
    console.log("PASS: frozen " + label + " text, legacy GitHub, forge and review attachments reached the provider");

    const failure = "Synthetic provider prompt failure";
    assert.equal((await sendPrompt("qualify timeline error")).accepted, true);
    const failed = await complete(agentId, "turn_failed");
    assert.ok(failed.error.endsWith(failure), failed.error);
    const history = await call("fetch_agent_timeline_request",
      { agentId, direction: "tail", limit: 100 }, "fetch_agent_timeline_response");
    assert.ok(history.entries.some(({ item }) => item.type === "error" && item.message === failed.error));
    console.log("PASS: frozen " + label + " provider failure becomes a persisted timeline error");
  } finally {
    socket.terminate();
  }
});
