#!/usr/bin/env node
// Used by hub_status_journey.py with the private synthetic Hub and host.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, worker, origin] = process.argv.slice(2);
const token = process.env.HUB_STATUS_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && worker && origin && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const request = "hub.management.daemon.get_status.request";

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requestId = randomUUID();
  let outgoing;
  let incoming;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.requestId === requestId) outgoing = frame;
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => token, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (bytes, binary) => {
        if (binary) return;
        const frame = JSON.parse(bytes.toString());
        if (frame.message?.payload?.requestId === requestId) incoming = frame;
      });
      return socket;
    },
  });
  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.hubRelationship, true);
    const result = await client.getHubStatus(requestId);
    assert.deepEqual(WSInboundMessageSchema.parse(outgoing).message, { type: request, requestId });
    const parsed = WSOutboundMessageSchema.parse(incoming).message;
    assert.equal(parsed.type, "hub.management.daemon.get_status.response");
    assert.deepEqual(parsed.payload, result);
    assert.deepEqual(result, { requestId, status: {
      state: "connected", daemonId: worker, hubOrigin: origin, permissions: ["hub.execute"],
      connectedAt: null, lastError: null,
    } });
    console.log("PASS: " + label + " pinned SDK parses owner Hub relationship status");
  } finally {
    await client.close();
  }
});
