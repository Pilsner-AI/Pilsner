#!/usr/bin/env node
// Run by script_tunnel_journey.py against its disposable loopback host.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, owner, neighbor, portText, ledger] = process.argv.slice(2);
const token = process.env.SCRIPT_TUNNEL_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && owner && neighbor && portText && ledger && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const port = Number(portText);
assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
assert.notEqual(owner, neighbor);
const prefix = "workspace.script.tunnel.";
const list = "tunnel.providers.list";
const url = "https://pilsner-script-fixture.trycloudflare.com";

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requests = new Map();
  const replies = new Map();
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type.startsWith(prefix) || frame.message?.type === list + ".request")
          requests.set(frame.message.requestId, frame);
      }
      return super.send(data, ...args);
    }
  }
  const client = new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => token, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: socketUrl => {
      const socket = new Socket(socketUrl, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const requestId = frame.message?.payload?.requestId;
        if (requests.has(requestId)) replies.set(requestId, frame);
      });
      return socket;
    },
  });

  async function call(action, workspaceId, input = {}) {
    const requestId = randomUUID();
    const fields = { workspaceId, scriptName: "web", ...input };
    const payload = action === "open"
      ? await client.openWorkspaceScriptTunnel({ ...fields, providerId: "preview" }, requestId)
      : await client.closeWorkspaceScriptTunnel(fields, requestId);
    const inbound = WSInboundMessageSchema.parse(requests.get(requestId)).message;
    const outbound = WSOutboundMessageSchema.parse(replies.get(requestId)).message;
    assert.deepEqual(inbound, {
      type: prefix + action + ".request", ...fields, requestId,
      ...(action === "open" ? { providerId: "preview" } : {}),
    });
    assert.equal(outbound.type, prefix + action + ".response");
    assert.equal(outbound.payload.requestId, requestId);
    assert.equal(outbound.payload.workspaceId, workspaceId);
    assert.deepEqual(outbound.payload, payload);
    return payload;
  }

  async function discover() {
    const requestId = randomUUID();
    const payload = await client.listTunnelProviders(requestId);
    const inbound = WSInboundMessageSchema.parse(requests.get(requestId)).message;
    const raw = replies.get(requestId);
    const outbound = WSOutboundMessageSchema.parse(raw).message;
    assert.deepEqual(inbound, { type: list + ".request", requestId });
    assert.equal(outbound.type, list + ".response");
    assert.equal(outbound.payload.requestId, requestId);
    assert.deepEqual(outbound.payload, payload);
    assert.deepEqual(payload.providers.map(profile => profile.id), ["preview"]);
    assert.equal(payload.providers[0].availability.status, "available");
    for (const marker of [dirname(ledger), "service_fixture.py", "synthetic-tunnel", "hidden-"]) {
      assert.ok(!JSON.stringify(raw).includes(marker), "Discovery exposed internal configuration");
    }
  }

  const spawns = () => readFileSync(ledger, "utf8").trim().split("\n").map(line => JSON.parse(line));
  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.workspaceScriptTunnels, true);
    await discover();
    const count = spawns().length;
    const denied = await call("open", neighbor);
    assert.ok(denied.error);
    assert.equal(denied.script?.tunnel ?? null, null);
    assert.equal(spawns().length, count);

    const opened = await call("open", owner);
    assert.equal(opened.error, null);
    assert.equal(opened.scriptName, "web");
    assert.equal(opened.script.port, port);
    assert.equal(opened.script.hostname, "127.0.0.1");
    assert.equal(opened.script.lifecycle, "running");
    const tunnel = opened.script.tunnel;
    assert.ok(tunnel.exposureId);
    assert.equal(tunnel.providerId, "preview");
    assert.equal(tunnel.state, "ready");
    assert.equal(tunnel.url, url);
    assert.equal(tunnel.stability, "ephemeral");
    assert.equal(tunnel.error, null);
    assert.equal(spawns().length, count + 1);
    assert.equal(spawns().at(-1).args.at(-1), "http://127.0.0.1:" + port);
    const repeated = await call("open", owner);
    assert.deepEqual(repeated.script.tunnel, tunnel);
    assert.equal(spawns().length, count + 1);

    const closed = await call("close", owner);
    assert.equal(closed.error, null);
    assert.equal(closed.script.lifecycle, "running");
    assert.equal(closed.script.port, port);
    assert.equal(closed.script.tunnel ?? null, null);
    console.log("PASS: " + label + " SDK scoped tunnel discovery, open, reuse and close");
  } finally {
    await client.close();
  }
});
