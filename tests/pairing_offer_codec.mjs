#!/usr/bin/env node
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, binary, root] = process.argv.slice(2);
const credential = process.env.PAIRING_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && binary && root && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);

const requestType = "daemon.get_pairing_offer.request";
const responseType = "daemon.get_pairing_offer.response";
const prefix = "pilsner-invite-v1.";

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requestId = randomUUID();
  let outbound, inbound, owner;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type === requestType) outbound = frame;
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws",
    clientId: randomUUID(),
    clientType: "browser",
    localCredential: () => credential,
    reconnect: { enabled: false },
    livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binaryFrame) => {
        if (binaryFrame) return;
        const frame = JSON.parse(data.toString());
        const message = frame.message;
        if (message?.type === "status" && message.payload?.status === "server_info")
          owner = message.payload.features?.pilsnerPairingInvitations;
        if (message?.type === responseType && message.payload?.requestId === requestId)
          inbound = frame;
      });
      return socket;
    },
  });

  try {
    await client.connect();
    assert.equal(owner, true);
    const offer = await client.getDaemonPairingOffer({ requestId, timeout: 10_000 });
    const parsedRequest = WSInboundMessageSchema.safeParse(outbound);
    const parsedResponse = WSOutboundMessageSchema.safeParse(inbound);
    assert.ok(parsedRequest.success && parsedResponse.success, "Pinned contract rejected a pairing frame");
    assert.equal(parsedRequest.data.message.type, requestType);
    assert.equal(parsedRequest.data.message.requestId, requestId);
    assert.equal(parsedResponse.data.message.type, responseType);
    assert.equal(parsedResponse.data.message.payload.requestId, requestId);
    assert.equal(offer.requestId, requestId);
    assert.equal(offer.relayEnabled, true);
    assert.equal(offer.qr, null);
    assert.ok(offer.url.startsWith(prefix), "SDK did not receive a CLI invitation");
    assert.ok(offer.url === parsedResponse.data.message.payload.url, "SDK changed the invitation");
    const redeem = name => spawnSync(binary, [
      "--home", join(root, label + "-" + name), "--json", "host", "add", "-", "--name", name,
    ], { input: offer.url, encoding: "utf-8", timeout: 20_000,
      env: { PATH: process.env.PATH, HOME: root, TMPDIR: root, LANG: "C.UTF-8" } });
    const device = redeem("viewer");
    assert.ok(device.status === 0, "CLI could not redeem the SDK invitation");
    const info = JSON.parse(device.stdout);
    assert.equal(info.scope, "observe");
    const replay = redeem("repeat");
    assert.ok(replay.status !== null && replay.status !== 0, "CLI accepted a reused invitation");
    assert.ok(!device.stderr.includes(prefix) && !replay.stderr.includes(prefix),
      "CLI leaked an invitation token");
    console.log("PASS: " + label + " SDK pairing response, CLI redemption, and replay rejection");
  } finally {
    await client.close();
  }
});
