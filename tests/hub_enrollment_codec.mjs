#!/usr/bin/env node
// Run by hub_enrollment_journey.py with a private, synthetic Hub.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, unlinkSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, origin, registration] = process.argv.slice(2);
const credential = process.env.HUB_ENROLLMENT_CREDENTIAL;
const grants = JSON.parse(process.env.HUB_ENROLLMENT_TOKENS ?? "[]");
assert.ok(deps && release && main && listen && origin && registration && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
assert.ok(grants.length === 2 && grants.every(value => /^[a-f0-9]{64}$/.test(value)));
const GET = "hub.management.daemon.get_status";
const ENROLL = "hub.management.daemon.connect";
const empty = { state: "not_connected", daemonId: null, hubOrigin: null,
  permissions: [], connectedAt: null, lastError: null };

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const index = label === "0.20.1" ? 0 : 1;
  if (index) unlinkSync(registration);
  const grant = grants[index];
  let requestId = randomUUID();
  let sent;
  let received;
  let features;
  let workerKey;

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
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        if (frame.message?.payload?.requestId === requestId) received = frame;
        if (frame.message?.payload?.status === "server_info") features = frame.message.payload.features;
      });
      return socket;
    },
  });

  function check(kind, result, code) {
    assert.ok(sent && received, "Missing correlated Hub enrollment frames");
    const input = WSInboundMessageSchema.parse(sent).message;
    assert.equal(input.type, kind + ".request");
    assert.equal(input.requestId, requestId);
    if (kind === ENROLL) {
      assert.equal(input.hubUrl, origin);
      assert.deepEqual(input.permissions, []);
      assert.ok(input.token === grant, "Enrollment token changed in transit");
    }
    assert.ok(![credential, ...grants, workerKey].filter(Boolean)
      .some(value => JSON.stringify(received).includes(value)), "Hub returned private data");
    const reply = WSOutboundMessageSchema.parse(received).message;
    assert.equal(reply.payload.requestId, requestId);
    if (code) {
      assert.equal(reply.type, "rpc_error");
      assert.equal(reply.payload.requestType, kind + ".request");
      assert.equal(reply.payload.code, code);
    } else {
      assert.equal(reply.type, kind + ".response");
      assert.deepEqual(reply.payload, result);
    }
    sent = received = undefined;
  }

  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.hubRelationship, true);
    assert.equal(features?.pilsnerHubEnrollAfterStatus, true);
    const before = await client.getHubStatus(requestId);
    check(GET, before);
    assert.deepEqual(before.status, empty);
    const enrolled = await client.connectHub(origin, grant, [], requestId);
    const saved = JSON.parse(readFileSync(registration, "utf8"));
    workerKey = saved.token;
    assert.ok(/^[a-f0-9]{64}$/.test(workerKey));
    check(ENROLL, enrolled);
    const connected = { state: "connected", daemonId: saved.id, hubOrigin: origin,
      permissions: [], connectedAt: null, lastError: null };
    assert.deepEqual(enrolled.status, connected);
    assert.ok(saved.id && saved.origin === origin && /^daemon-[a-f0-9]{32}$/.test(saved.name));
    assert.equal(saved.grantRevision, 0);
    assert.deepEqual(saved.workspaces, []);
    await assert.rejects(client.connectHub(origin, grant, [], requestId), { code: "hub_status_required" });
    check(ENROLL, undefined, "hub_status_required");
    requestId = randomUUID();
    const refreshed = await client.getHubStatus(requestId);
    check(GET, refreshed);
    assert.deepEqual(refreshed.status, connected);
    console.log("PASS: " + label + " SDK same-ID presence enrollment, persisted identity and replay refusal");
  } finally {
    await client.close();
  }
});
