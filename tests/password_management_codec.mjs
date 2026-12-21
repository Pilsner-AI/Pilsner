#!/usr/bin/env node
// Run by password_management_journey.py against its disposable, restarted daemon.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen] = process.argv.slice(2);
const token = process.env.PASSWORD_MANAGEMENT_FIXTURE_TOKEN;
assert.ok(deps && release && main && listen && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const requestType = "daemon.auth.password.set.request";
const responseType = "daemon.auth.password.set.response";
const sentinel = "sdk-password-fixture-";

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const first = sentinel + randomUUID();
  const second = sentinel + randomUUID();
  const incorrect = sentinel + randomUUID();
  const requests = new Map();
  const replies = new Map();
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type === requestType) requests.set(frame.message.requestId, frame);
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
        const id = frame.message?.payload?.requestId;
        if (requests.has(id)) replies.set(id, frame);
      });
      return socket;
    },
  });

  function verify(fields, requestId, response) {
    const inbound = WSInboundMessageSchema.parse(requests.get(requestId)).message;
    // Use a boolean assertion so diagnostics never echo fixture passwords.
    assert.ok(inbound.type === requestType && inbound.requestId === requestId &&
      inbound.password === fields.password && inbound.currentPassword === fields.currentPassword,
    "SDK changed the password request fields");
    const frame = replies.get(requestId);
    assert.ok(frame, "Missing correlated password reply");
    const encoded = JSON.stringify(frame);
    assert.ok(!encoded.includes(sentinel) && !encoded.includes(token), "Password response disclosed input");
    const outbound = WSOutboundMessageSchema.parse(frame).message;
    assert.equal(outbound.type, response);
    assert.equal(outbound.payload.requestId, requestId);
    return outbound.payload;
  }

  async function set(fields) {
    const requestId = randomUUID();
    const payload = await client.setDaemonPassword(fields, requestId);
    assert.deepEqual(verify(fields, requestId, responseType), payload);
    assert.equal(payload.passwordConfigured, fields.password !== null);
    assert.equal(payload.disconnectedSessionCount, 0);
  }

  async function passwordState(expected) {
    for (let attempt = 0; attempt < 100; attempt++) {
      if (client.getLastServerInfoMessage()?.passwordConfigured === expected) return;
      await delay(50);
    }
    assert.fail("Subscribed SDK did not receive the password configuration status update");
  }

  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.daemonPasswordManagement, true);
    const subscription = client.observeEvents(["status.server_info"]);
    await subscription.ready;
    await set({ password: first });
    await passwordState(true);
    const requestId = randomUUID();
    const fields = { password: second, currentPassword: incorrect };
    await assert.rejects(client.setDaemonPassword(fields, requestId), error => {
      assert.equal(error.code, "incorrect_password");
      assert.ok(!error.message.includes(sentinel) && !error.message.includes(token));
      return true;
    });
    const failure = verify(fields, requestId, "rpc_error");
    assert.equal(failure.code, "incorrect_password");
    assert.equal(failure.requestType, requestType);
    await set({ password: second, currentPassword: first });
    await set({ password: null });
    await passwordState(false);
    await subscription.release();
    console.log("PASS: " + label + " SDK password setup, correlated refusal, change and clear");
  } finally {
    await client.close();
  }
});
