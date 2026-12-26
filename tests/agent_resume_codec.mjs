// Invoked by agent_resume_journey.py with a synthetic saved session.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, listen, agentId, sessionId] = process.argv.slice(2);
const credential = process.env.RESUME_FIXTURE_CREDENTIAL;
assert.match(listen, /^127\.0\.0\.1:\d+$/);
assert.ok(credential && agentId && sessionId);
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
