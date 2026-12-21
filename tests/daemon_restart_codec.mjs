#!/usr/bin/env node
// Run by daemon_restart_journey.py against successive disposable background daemons.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, selected, listen, mode] = process.argv.slice(2);
const token = process.env.DAEMON_RESTART_FIXTURE_TOKEN;
assert.ok(deps && release && main && token);
assert.ok(selected === "0.20.1" || selected === "main");
assert.ok(mode === "preserve" || mode === "close");
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const killTerminals = mode === "close";

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema,
    RestartRequestedStatusPayloadSchema }, WebSocket,
) => {
  if (label !== selected) return;
  const clientId = randomUUID();
  const requestId = randomUUID();
  const reason = label === "0.20.1" ? "frozen SDK restart fixture" : undefined;
  const reasonField = reason === undefined ? {} : { reason };
  let request;
  let reply;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type === "restart_server_request" &&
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
    if (killTerminals) {
      assert.equal(client.getLastServerInfoMessage()?.features?.terminalsSurviveRestart, true);
    }
    const result = await client.restartServer(reason, requestId, { timeout: 20_000, killTerminals });
    assert.ok(request && reply, "Missing correlated SDK restart request or reply");
    assert.deepEqual(WSInboundMessageSchema.parse(request), {
      type: "session",
      message: {
        type: "restart_server_request", requestId, ...reasonField,
        ...(killTerminals ? { killTerminals: true } : {}),
      },
    });
    const outbound = WSOutboundMessageSchema.parse(reply);
    assert.equal(outbound.type, "session");
    assert.equal(outbound.message.type, "status");
    const payload = RestartRequestedStatusPayloadSchema.parse(outbound.message.payload);
    assert.deepEqual(payload, { status: "restart_requested", clientId, requestId, ...reasonField });
    assert.deepEqual(result, payload);
  } finally {
    await client.close();
  }
  console.log("PASS: " + label + " SDK " + mode + " restart request and correlated acknowledgement");
});
