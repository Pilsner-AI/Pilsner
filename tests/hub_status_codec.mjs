#!/usr/bin/env node
// Used by hub_status_journey.py with the private synthetic Hub and host.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile, stat, writeFile } from "node:fs/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, worker, origin, registration] = process.argv.slice(2);
const token = process.env.HUB_STATUS_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && worker && origin && registration && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const request = "hub.management.daemon.get_status.request";
const disconnect = "hub.management.daemon.disconnect.request";
const absent = {
  state: "not_connected", daemonId: null, hubOrigin: null, permissions: [],
  connectedAt: null, lastError: null,
};
const warning = "Local registration removed without contacting Hub. Revoke the worker on Hub separately.";
const fixture = await readFile(registration);

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  let requestId = randomUUID();
  let outgoing;
  let incoming;
  let features;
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
        if (frame.message?.payload?.status === "server_info") features = frame.message.payload.features;
      });
      return socket;
    },
  });
  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.hubRelationship, true);
    assert.equal(features?.pilsnerHubStatus, true);
    assert.equal(features?.pilsnerHubDisconnectAfterStatus, true);
    const result = await client.getHubStatus(requestId);
    assert.deepEqual(WSInboundMessageSchema.parse(outgoing).message, { type: request, requestId });
    const parsed = WSOutboundMessageSchema.parse(incoming).message;
    assert.equal(parsed.type, "hub.management.daemon.get_status.response");
    assert.deepEqual(parsed.payload, result);
    assert.deepEqual(result, { requestId, status: {
      state: "connected", daemonId: worker, hubOrigin: origin, permissions: ["hub.execute"],
      connectedAt: null, lastError: null,
    } });
    for (const force of [false, true]) {
      if (force) {
        requestId = randomUUID();
        assert.equal((await client.getHubStatus(requestId)).status.daemonId, worker);
      }
      const result = await client.disconnectHub(force, requestId);
      assert.deepEqual(WSInboundMessageSchema.parse(outgoing).message, {
        type: disconnect, requestId, force,
      });
      const parsed = WSOutboundMessageSchema.parse(incoming).message;
      assert.equal(parsed.type, "hub.management.daemon.disconnect.response");
      assert.deepEqual(parsed.payload, result);
      assert.deepEqual(result, force ? { requestId, status: absent, warning } : { requestId, status: absent });
      await assert.rejects(stat(registration), { code: "ENOENT" });
      await writeFile(registration, fixture, { mode: 0o600, flag: "wx" });
    }
    console.log("PASS: " + label + " pinned SDK parses owner Hub status and same-ID revocation/force-local disconnect");
  } finally {
    await client.close();
  }
});
