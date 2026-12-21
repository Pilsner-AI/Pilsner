#!/usr/bin/env node
// The live synthetic peers stay idle between rosters until the next stage file.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, root, claude, omp] = process.argv.slice(2);
const token = process.env.PROVIDER_JOBS_CREDENTIAL;
assert.ok(deps && release && main && listen && root && claude && omp && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const list = "agent.background_work.list";
const update = "agent.background_work.update";
const subscribe = "session.events.set_subscription";
const forbidden = ["fixture-private-provider-command", "fixture-private-native-job",
  "Child fixture", "Workflow fixture"];

function safe(frame) {
  const text = JSON.stringify(frame);
  assert.ok(!forbidden.some(value => text.includes(value)), "Raw wire exposed hidden job metadata");
}

function rows(items, stage) {
  assert.equal(items.length, 2);
  const shell = items.find(row => row.kind === "shell");
  const monitor = items.find(row => row.kind === "monitor");
  assert.equal(shell?.description, "Check fixture " + stage);
  assert.equal(monitor?.description, "Monitor fixture");
  for (const row of items) {
    assert.ok(row.id && Number.isFinite(Date.parse(row.startedAt)));
    assert.equal(row.command, undefined);
    assert.equal(row.stopToken, undefined);
    assert.notEqual(row.canStop, true);
  }
  return [shell.id, monitor.id];
}

function advance(adapter, stage) {
  const draft = join(root, adapter + ".new");
  writeFileSync(draft, String(stage));
  renameSync(draft, join(root, adapter + ".stage"));
}

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requests = new Map();
  const responses = new Map();
  const updates = [];
  const delivered = [];
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if ([list + ".request", subscribe + ".request"].includes(frame.message?.type)) {
          requests.set(frame.message.requestId, frame);
        }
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
        if (requests.has(id)) responses.set(id, frame);
        if (frame.message?.type === update) updates.push(frame);
      });
      return socket;
    },
  });
  client.on(update, message => delivered.push(message.payload));

  function check(kind, requestId) {
    const request = WSInboundMessageSchema.parse(requests.get(requestId)).message;
    const raw = responses.get(requestId);
    assert.ok(raw, "Missing correlated provider job response");
    safe(raw);
    const reply = WSOutboundMessageSchema.parse(raw).message;
    assert.equal(request.type, kind + ".request");
    assert.equal(request.requestId, requestId);
    assert.equal(reply.type, kind + ".response");
    assert.equal(reply.payload.requestId, requestId);
    return { request, payload: reply.payload };
  }

  async function read(agent, stage) {
    const requestId = randomUUID();
    const items = await client.listAgentBackgroundWork(agent, { requestId, timeout: 10_000 });
    const { request, payload } = check(list, requestId);
    assert.equal(request.agentId, agent);
    assert.equal(payload.agentId, agent);
    assert.equal(payload.error, null);
    assert.deepEqual(payload.items, items);
    return rows(items, stage);
  }

  async function observe(agent, subscriptionId, stage, ids) {
    const deadline = Date.now() + 10_000;
    while ((!updates.length || !delivered.length) && Date.now() < deadline) await delay(30);
    assert.equal(updates.length, 1, "Expected exactly one update for the changed agent");
    assert.equal(delivered.length, 1, "Expected SDK to deliver exactly one update");
    const raw = updates.shift();
    safe(raw);
    const event = WSOutboundMessageSchema.parse(raw).message;
    assert.equal(event.type, update);
    assert.deepEqual(event.payload, delivered.shift());
    assert.equal(event.payload.agentId, agent);
    assert.equal(event.payload.subscriptionId, subscriptionId);
    assert.deepEqual(rows(event.payload.items, stage), ids);
  }

  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.agentBackgroundWork, true);
    const stage = label === "0.20.1" ? 1 : 2;
    const before = [await read(claude, stage - 1), await read(omp, stage - 1)];
    assert.ok(before[0].every(id => !before[1].includes(id)));
    const subscription = client.observeAgentBackgroundWork();
    const selection = await subscription.ready;
    assert.ok(selection.subscriptionId);
    const { request, payload } = check(subscribe, selection.requestId);
    assert.deepEqual(request.events, [update]);
    assert.equal(payload.subscriptionId, selection.subscriptionId);

    advance("claude", stage);
    await observe(claude, selection.subscriptionId, stage, before[0]);
    assert.deepEqual(await read(omp, stage - 1), before[1]);
    advance("omp", stage);
    await observe(omp, selection.subscriptionId, stage, before[1]);
    assert.deepEqual(await read(omp, stage), before[1]);
    assert.deepEqual(await read(claude, stage), before[0]);
    await subscription.release();
    console.log("PASS: " + label + " SDK Claude and OMP live job snapshots and subscription updates");
  } finally {
    await client.close();
  }
});
