// Invoked by agent_resume_journey.py with a synthetic saved session.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, listen, agentId, sessionId] = process.argv.slice(2);
const credential = process.env.RESUME_FIXTURE_CREDENTIAL;
assert.match(listen, /^127\.0\.0\.1:\d+$/);
assert.ok(credential && agentId && sessionId);
const load = (name) => import(pathToFileURL(resolve(deps, "packages", name)));
const { strictProtocolCodec } = await load("client/dist/daemon-protocol-codec-strict.js");
const { leanProtocolCodec } = await load("client/dist/daemon-protocol-codec-lean.js");
const local = await load("protocol/dist/messages.js");
const wire = value => JSON.parse(JSON.stringify(value));

function compatibility(label, sdk, info) {
  // Some exported shapes have no live producer. Exercise the actual client decoders
  // with the resumed agent's snapshot, without injecting extra events into the host.
  const messages = [
    { type: "agent_status", payload: { agentId: info.id, status: info.status, info } },
    { type: "assistant_chunk", payload: { chunk: "saved\nreply \u2615" } },
    ...["markdown", "code", "diff", "image"].map(type => ({
      type: "artifact", payload: { type, id: randomUUID(), title: "Fixture",
        content: type === "image" ? "AAEC" : "first\nsecond", isBase64: type === "image" },
    })),
  ];
  for (const message of messages) {
    const expected = sdk.WSOutboundMessageSchema.parse(wire({ type: "session", message }));
    for (const codec of [strictProtocolCodec, leanProtocolCodec]) {
      const parsed = codec.validateOutbound(wire(expected));
      assert.equal(parsed.success, true, "client refused " + message.type);
      assert.deepEqual(sdk.WSOutboundMessageSchema.parse(wire(parsed.data)), expected);
    }
  }
  for (const [name, union, value] of [
    ["SendAgentMessageSchema", "WSInboundMessageSchema",
      { type: "send_agent_message", agentId: info.id, text: "preserve this", messageId: randomUUID() }],
    ["AgentListMessageSchema", "WSOutboundMessageSchema",
      { type: "agent_list", payload: { agents: [info] } }],
  ]) {
    const expected = sdk[name].parse(wire(value));
    const actual = local[name].parse(wire(expected));
    assert.deepEqual(sdk[name].parse(wire(actual)), expected);
    for (const protocol of [local, sdk]) {
      assert.equal(protocol[union].safeParse({ type: "session", message: wire(actual) }).success, false);
    }
  }
  console.log("PASS: " + label + " strict/lean outbound compatibility, standalone declarations and session rejection");
}
await withPinnedClients(deps, old, current, async (label, sdk, WebSocket) => {
  const frames = [];
  let socket;
  const client = new sdk.DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory(url) {
      socket = new WebSocket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (!binary) frames.push(JSON.parse(data.toString()));
      });
      return socket;
    },
  });
  try {
    await client.connect();
    const handle = { provider: "codex", sessionId };
    const agent = await client.resumeAgent(handle);
    assert.equal(agent.id, agentId);
    assert.deepEqual(agent.persistence, handle);
    await client.cancelAgent(agentId);
    const payload = (kind) => sdk.WSOutboundMessageSchema.parse(
      frames.find((frame) => frame.message?.type === kind
        && (kind !== "status" || frame.message.payload.status === "agent_resumed")),
    ).message.payload;
    const resumed = sdk.AgentResumedStatusPayloadSchema.parse(payload("status"));
    assert.equal(resumed.agent.id, agentId);
    assert.ok(resumed.timelineSize > 0 && resumed.requestId);
    compatibility(label, sdk, resumed.agent);
    const cancelled = payload("cancel_agent_response");
    assert.equal(cancelled.agent.id, agentId);
    assert.equal(cancelled.error, null);
    assert.ok(cancelled.requestId && cancelled.requestId !== resumed.requestId);
    const uncorrelatedCancel = { type: "session", message: {
      type: "cancel_agent_request", agentId: "missing-fixture",
    } };
    socket.send(JSON.stringify(sdk.WSInboundMessageSchema.parse(uncorrelatedCancel)));
    await client.ping();
    const event = payload("activity_log");
    assert.equal(event.type, "error");
    assert.ok(event.id && event.timestamp instanceof Date);
    assert.match(event.content, /cancel/i);
    assert.doesNotMatch(event.content, /missing-fixture/);
    console.log("PASS: " + label + " SDK resumed a saved agent, cancelled idle work and decoded a safe activity error");
  } finally {
    await client.close();
  }
});
