#!/usr/bin/env node
// Run by daemon_shutdown_journey.py against one disposable foreground daemon per pin.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, selected, listen] = process.argv.slice(2);
const token = process.env.DAEMON_SHUTDOWN_FIXTURE_TOKEN;
assert.ok(deps && release && main && token);
assert.ok(selected === "0.20.1" || selected === "main");
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema,
    ShutdownRequestedStatusPayloadSchema }, WebSocket,
) => {
  if (label !== selected) return;
  const clientId = randomUUID();
  const requestId = randomUUID();
  let request;
  let reply;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type === "shutdown_server_request" &&
            frame.message.requestId === requestId) request = frame;
      }
      return super.send(data, ...args);
    }
  }

  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId, clientType: "browser",
    localCredential: () => token, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        if (frame.message?.payload?.requestId === requestId) reply = frame;
      });
      return socket;
    },
  });

  try {
    await client.connect();
    const result = await client.shutdownServer({ requestId, keepTerminals: true, timeout: 10_000 });
    assert.ok(request && reply, "Missing correlated SDK shutdown request or reply");
    assert.deepEqual(WSInboundMessageSchema.parse(request), {
      type: "session",
      message: { type: "shutdown_server_request", requestId, keepTerminals: true },
    });
    const outbound = WSOutboundMessageSchema.parse(reply);
    assert.equal(outbound.type, "session");
    assert.equal(outbound.message.type, "status");
    const payload = ShutdownRequestedStatusPayloadSchema.parse(outbound.message.payload);
    assert.deepEqual(payload, { status: "shutdown_requested", clientId, requestId });
    assert.deepEqual(result, payload);
  } finally {
    await client.close();
  }
  console.log("PASS: " + label + " SDK shutdown request and correlated acknowledgement");
});
