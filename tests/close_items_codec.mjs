#!/usr/bin/env node
// Called by close_items_journey.py while the disposable PTYs exist.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, input, output] = process.argv.slice(2);
const token = process.env.CLOSE_ITEMS_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && input && output && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const cases = JSON.parse(readFileSync(input, "utf8"));
const receipts = {};

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const batch = cases[label];
  const requestId = randomUUID();
  let sent;
  let received;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.requestId === requestId) sent = frame;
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
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        if (frame.message?.payload?.requestId === requestId) received = frame;
      });
      return socket;
    },
  });

  try {
    await client.connect();
    const result = await client.closeItems(batch, requestId);
    assert.deepEqual(WSInboundMessageSchema.parse(sent).message, {
      type: "close_items_request", requestId, ...batch,
    });
    assert.ok(received);
    assert.ok(!JSON.stringify(received).includes(token));
    const response = WSOutboundMessageSchema.parse(received).message;
    assert.equal(response.type, "close_items_response");
    assert.deepEqual(response.payload, result);
    assert.deepEqual(received.message.payload, result);
    assert.equal(result.requestId, requestId);
    assert.deepEqual(result.agents.map(row => row.agentId), batch.agentIds.slice(1));
    for (const row of result.agents) assert.ok(Number.isFinite(Date.parse(row.archivedAt)));
    assert.deepEqual(result.agents[0], result.agents[2]);
    assert.deepEqual(result.terminals, batch.terminalIds.map((terminalId, index) =>
      ({ terminalId, success: index !== 1 })));
    receipts[label] = result;
    console.log("PASS: " + label + " SDK mixed close-items response and duplicate outcomes");
  } finally {
    await client.close();
  }
});

writeFileSync(output, JSON.stringify(receipts), { mode: 0o600, flag: "wx" });
