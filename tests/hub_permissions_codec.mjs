#!/usr/bin/env node
// The Python journey owns both disposable records and the loopback server.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, renameSync, writeFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, origin, worker, registration, remote] = process.argv.slice(2);
const credential = process.env.HUB_PERMISSIONS_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && origin && worker && registration && remote && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const statusKind = "hub.management.daemon.get_status";
const permissionsKind = "hub.management.daemon.permissions.update";
const feature = "pilsnerHubRevokeExecutionAfterStatus";
const original = JSON.parse(readFileSync(registration, "utf8"));
const initialRemote = JSON.parse(readFileSync(remote, "utf8"));
const privateValues = [credential, original.token, initialRemote.location, original.workspaces[0]];

function restore(path, data) {
  const next = path + ".sdk-new";
  writeFileSync(next, JSON.stringify(data), { mode: 0o600, flag: "wx" });
  renameSync(next, path);
}
function safe(frame) {
  assert.ok(!privateValues.some(value => JSON.stringify(frame).includes(value)), "Hub data leaked");
}
function expected(execution) {
  return { state: "connected", daemonId: worker, hubOrigin: origin,
    permissions: execution ? ["hub.execute"] : [], connectedAt: null, lastError: null };
}

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  restore(registration, original);
  restore(remote, initialRemote);
  let outgoing;
  let incoming;
  let features;
  let id = randomUUID();

  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.requestId === id) outgoing = frame;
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
        if (frame.message?.payload?.requestId === id) incoming = frame;
        if (frame.message?.payload?.status === "server_info") {
          safe(frame);
          features = frame.message.payload.features;
        }
      });
      return socket;
    },
  });

  function verify(kind, fields, result, code) {
    assert.deepEqual(WSInboundMessageSchema.parse(outgoing).message,
      { type: kind + ".request", requestId: id, ...fields });
    assert.ok(incoming, "Missing correlated Hub response");
    safe(incoming);
    const response = WSOutboundMessageSchema.parse(incoming).message;
    assert.equal(response.payload.requestId, id);
    if (code) {
      assert.equal(response.type, "rpc_error");
      assert.equal(response.payload.requestType, kind + ".request");
      assert.equal(response.payload.code, code);
    } else {
      assert.equal(response.type, kind + ".response");
      assert.deepEqual(response.payload, result);
    }
    outgoing = incoming = undefined;
  }

  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.hubRelationship, true);
    assert.equal(features?.[feature], true);
    const grant = { grant: ["hub.execute"], revoke: [] };
    await assert.rejects(client.updateHubPermissions({ grant: grant.grant }, id), { code: "unsupported" });
    verify(permissionsKind, grant, undefined, "unsupported");

    const review = await client.getHubStatus(id);
    verify(statusKind, {}, review);
    assert.deepEqual(review, { requestId: id, status: expected(true) });

    const revoke = { grant: [], revoke: ["hub.execute"] };
    const result = await client.updateHubPermissions({ revoke: revoke.revoke }, id);
    verify(permissionsKind, revoke, result);
    assert.deepEqual(result, { requestId: id, status: expected(false) });
    await assert.rejects(client.updateHubPermissions({ revoke: revoke.revoke }, id), {
      code: "hub_status_required",
    });
    verify(permissionsKind, revoke, undefined, "hub_status_required");

    id = randomUUID();
    const refreshed = await client.getHubStatus(id);
    verify(statusKind, {}, refreshed);
    assert.deepEqual(refreshed.status, expected(false));
    const saved = JSON.parse(readFileSync(registration, "utf8"));
    assert.ok(JSON.stringify(saved.token) === JSON.stringify(original.token), "Worker key changed");
    assert.ok(saved.id === worker && saved.origin === origin && saved.name === original.name);
    assert.deepEqual(saved.workspaces, []);
    assert.equal(saved.pendingWorkspaces, undefined);
    assert.equal(saved.grantRevision, original.grantRevision + 1);
    console.log("PASS: " + label + " SDK fresh status, one-use revocation and unchanged worker identity");
  } finally {
    await client.close();
  }
});
