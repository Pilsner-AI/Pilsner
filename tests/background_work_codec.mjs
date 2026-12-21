#!/usr/bin/env node
// Run by background_work_journey.py against its disposable, restarted daemon.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, agentA, itemA, agentB, itemB] = process.argv.slice(2);
const credential = process.env.BACKGROUND_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && agentA && itemA && agentB && itemB && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
assert.notEqual(agentA, agentB);
assert.notEqual(itemA, itemB);
const list = "agent.background_work.list";
const stop = "agent.background_work.stop";
const subscribe = "session.events.set_subscription";
const releaseSubscription = "subscription.release";
const update = "agent.background_work.update";
const methods = new Set([list, stop, subscribe, releaseSubscription].map(kind => kind + ".request"));

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const [agent, itemId] = label === "0.20.1" ? [agentA, itemA] : [agentB, itemB];
  const requests = new Map();
  const responses = new Map();
  const observed = [];
  const stopped = Promise.withResolvers();

  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (methods.has(frame.message?.type)) requests.set(frame.message.requestId, frame);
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
        const body = frame.message?.payload;
        if (requests.has(body?.requestId)) responses.set(body.requestId, frame);
        if (frame.message?.type === update) {
          observed.push(frame);
          if (body.agentId === agent && body.items.length === 0) stopped.resolve();
        }
      });
      return socket;
    },
  });

  function verify(kind, requestId) {
    const request = WSInboundMessageSchema.parse(requests.get(requestId)).message;
    const response = WSOutboundMessageSchema.parse(responses.get(requestId)).message;
    assert.equal(request.type, kind + ".request");
    assert.equal(request.requestId, requestId);
    assert.equal(response.type, kind + ".response");
    assert.equal(response.payload.requestId, requestId);
    return { request, payload: response.payload };
  }

  async function read(expected) {
    const requestId = randomUUID();
    const items = await client.listAgentBackgroundWork(agent, { requestId, timeout: 10_000 });
    const { request, payload } = verify(list, requestId);
    assert.equal(request.agentId, agent);
    assert.equal(payload.agentId, agent);
    assert.equal(payload.error, null);
    assert.deepEqual(payload.items, items);
    assert.deepEqual(items.map(item => item.id), expected);
    return items;
  }

  try {
    await client.connect();
    const features = client.getLastServerInfoMessage()?.features;
    assert.equal(features?.agentBackgroundWork, true);
    assert.equal(features?.agentBackgroundWorkStop, true);
    const [item] = await read([itemId]);
    assert.equal(item.kind, "heartbeat");
    assert.equal(item.description, "Fixture heartbeat");
    assert.equal(item.command, undefined);
    assert.ok(item.canStop && item.stopToken);
    assert.ok(!JSON.stringify(item).includes("private background work fixture prompt"));
    assert.deepEqual(observed, []);

    const subscription = client.observeAgentBackgroundWork();
    const selection = await subscription.ready;
    assert.ok(selection.subscriptionId);
    const subscribed = verify(subscribe, selection.requestId);
    assert.deepEqual(subscribed.request.events, [update]);
    assert.equal(subscribed.payload.subscriptionId, selection.subscriptionId);

    const requestId = randomUUID();
    const badToken = "fixture-invalid-token";
    await assert.rejects(
      client.stopAgentBackgroundWork(agent, { ...item, stopToken: badToken }, { requestId, timeout: 10_000 }),
      { message: "Background work is no longer available to stop" },
    );
    const attempt = verify(stop, requestId);
    assert.equal(attempt.request.stopToken, badToken);
    assert.equal(attempt.payload.agentId, agent);
    assert.equal(attempt.payload.itemId, itemId);
    assert.equal(attempt.payload.error, "Background work is no longer available to stop");
    assert.deepEqual(await read([itemId]), [item]);

    const stopId = randomUUID();
    await client.stopAgentBackgroundWork(agent, item, { requestId: stopId, timeout: 10_000 });
    const success = verify(stop, stopId);
    assert.equal(success.request.agentId, agent);
    assert.equal(success.request.itemId, itemId);
    assert.equal(success.request.stopToken, item.stopToken);
    assert.equal(success.payload.agentId, agent);
    assert.equal(success.payload.itemId, itemId);
    assert.equal(success.payload.error, null);
    const timer = setTimeout(() => stopped.reject(new Error("Missing empty inventory update")), 15_000);
    try {
      await stopped.promise;
    } finally {
      clearTimeout(timer);
    }
    const updates = observed.map(frame => WSOutboundMessageSchema.parse(frame).message.payload);
    assert.deepEqual(updates, [{ subscriptionId: selection.subscriptionId, agentId: agent, items: [] }]);
    await read([]);
    await subscription.release();
    const released = [...requests.values()].find(({ message }) =>
      message.type === releaseSubscription + ".request" && message.subscriptionId === selection.subscriptionId);
    assert.ok(released);
    assert.equal(verify(releaseSubscription, released.message.requestId).payload.subscriptionId,
      selection.subscriptionId);
    console.log("PASS: " + label + " SDK heartbeat inventory, typed stop failure, owned update, and release");
  } finally {
    await client.close();
  }
});
