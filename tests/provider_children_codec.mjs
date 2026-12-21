#!/usr/bin/env node
// Run by provider_children_journey.py after the same synthetic host restarts.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, parent, foreign, child] = process.argv.slice(2);
const credential = process.env.CHILD_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && parent && foreign && child && credential);
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const list = "agent.provider_subagents.list";
const history = "agent.provider_subagents.timeline.get";
const events = "session.events.set_subscription";
const releaseEvent = "subscription.release";
const update = "agent.provider_subagents.update";
const methods = new Set([list, history, events, releaseEvent].map((kind) => kind + ".request"));

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requests = new Map();
  const responses = new Map();
  const unsolicited = [];
  const completion = Promise.withResolvers();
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
    capabilities: { provider_subagents: true, projected_subagent_timeline: true },
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: (url) => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const id = frame.message?.payload?.requestId;
        if (requests.has(id)) responses.set(id, frame);
        if (frame.message?.type === update) {
          unsolicited.push(frame);
          const subagent = frame.message.payload.subagent;
          if (subagent?.id === child && subagent.status === "completed") completion.resolve();
        }
      });
      return socket;
    },
  });
  function verify(kind, id) {
    assert.equal(WSInboundMessageSchema.parse(requests.get(id)).message.type, kind + ".request");
    const reply = WSOutboundMessageSchema.parse(responses.get(id)).message;
    assert.equal(reply.type, kind + ".response");
    assert.equal(reply.payload.requestId, id);
    return reply.payload;
  }
  async function read(agent, target, options) {
    const requestId = randomUUID();
    const payload = await client.fetchProviderSubagentTimeline(agent, target, {
      ...options, requestId, timeout: 10_000,
    });
    assert.deepEqual(verify(history, requestId), payload);
    return payload;
  }
  try {
    await client.connect();
    const requestId = randomUUID();
    const children = await client.listProviderSubagents(parent, { requestId, timeout: 10_000 });
    assert.deepEqual(verify(list, requestId), children);
    assert.equal(children.subagents.length, 2);
    assert.equal(children.subagents[0].id, child);
    assert.ok(children.subagents.every((row) => row.parentAgentId === parent && row.status === "completed"));
    const tail = await read(parent, child, { limit: 1 });
    assert.equal(tail.projection, "projected");
    assert.equal(tail.hasOlder, true);
    const before = await read(parent, child, { direction: "before", limit: 1, cursor: tail.startCursor });
    assert.equal(before.hasNewer, true);
    assert.equal(before.epoch, tail.epoch);

    for (const [owner, target] of [[foreign, child], [parent, "unknown-child"]]) {
      const requestId = randomUUID();
      await assert.rejects(client.fetchProviderSubagentTimeline(owner, target, { requestId, timeout: 10_000 }));
      const failure = verify(history, requestId);
      assert.ok(failure.error);
      assert.deepEqual(failure.rows, []);
    }
    assert.equal([...requests.values()].some(({ message }) => message.type === events + ".request"), false);
    assert.deepEqual(unsolicited, []);
    const subscription = client.observeEvents([update]);
    const selection = await subscription.ready;
    assert.ok(selection.subscriptionId);
    assert.equal(verify(events, selection.requestId).subscriptionId, selection.subscriptionId);
    await client.sendAgentMessage(parent, "Child after release");
    const timer = setTimeout(() => completion.reject(new Error("Missing completed child update")), 15_000);
    try {
      await completion.promise;
    } finally {
      clearTimeout(timer);
    }
    const live = unsolicited.map((frame) => WSOutboundMessageSchema.parse(frame).message.payload);
    assert.ok(live.every((change) => change.subscriptionId === selection.subscriptionId));
    assert.deepEqual(live.map((change) => change.kind), ["upsert", "timeline", "upsert"]);
    assert.equal(live[0].subagent.id, child);
    assert.equal(live[0].subagent.status, "running");
    assert.equal(live[1].parentAgentId, parent);
    assert.equal(live[1].subagentId, child);
    assert.equal(live[1].seq, tail.endCursor.seq + 1);
    assert.equal(live[1].item.text, "Child-after-release");
    assert.equal(live[2].subagent.status, "completed");
    const after = await read(parent, child, { cursor: tail.endCursor });
    assert.equal(after.direction, "after");
    assert.deepEqual(after.rows.map((row) => row.item), [live[1].item]);
    await subscription.release();
    const released = [...requests.values()].find(({ message }) =>
      message.type === releaseEvent + ".request" && message.subscriptionId === selection.subscriptionId);
    assert.ok(released);
    assert.equal(verify(releaseEvent, released.message.requestId).subscriptionId, selection.subscriptionId);
    console.log("PASS: " + label + " SDK child list, history, refusal, and owned subscription");
  } finally {
    await client.close();
  }
});
