import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";
import { WebSocket } from "ws";
import { WSInboundMessageSchema, WSOutboundMessageSchema } from "../../packages/protocol/dist/messages.js";

export async function connection(listen, hello, capabilities = {}) {
  const ws = new WebSocket("ws://" + listen + "/ws");
  const inbox = [];
  ws.on("message", data => inbox.push(JSON.parse(data)));
  await once(ws, "open");
  const send = frame => ws.send(JSON.stringify(WSInboundMessageSchema.parse(frame)));
  const take = async (predicate, timeoutMs = 6000) => {
    const deadline = performance.now() + timeoutMs;
    while (performance.now() < deadline) {
      const index = inbox.findIndex(predicate);
      if (index >= 0) return WSOutboundMessageSchema.parse(inbox.splice(index, 1)[0]).message;
      await delay(5);
    }
    throw new Error(`Host fixture timed out after ${timeoutMs} ms: ` + inbox.map(x => x.message?.type).join(", "));
  };
  send({ ...hello, capabilities: { owned_subscriptions: true, explicit_event_subscriptions: true, ...capabilities } });
  assert.equal((await take(x => x.message?.type === "status")).payload.features.agentMessageQueue, true);
  const rpc = async (type, args, timeoutMs) => {
    const requestId = randomUUID();
    send({ type: "session", message: { type, requestId, ...args } });
    const reply = await take(x => x.message?.payload?.requestId === requestId, timeoutMs);
    assert.equal(reply.type, type.replace(/request$/, "response"), JSON.stringify(reply));
    return reply.payload;
  };
  const isUpdate = x => x.message?.type === "agent.queue.update";
  return {
    rpc,
    take,
    update: async () => (await take(isUpdate)).payload,
    noUpdates: () => assert.equal(inbox.some(isUpdate), false),
    close: () => ws.terminate(),
  };
}

export async function snapshotContract({ listen, hello, cwd, rpc }) {
  const owner = await connection(listen, hello, {
    compact_provider_snapshots: true, provider_snapshot_references: true,
  });
  try {
    const get = "get_providers_snapshot_request";
    const first = await owner.rpc(get, { cwd });
    assert.equal(first.cwd, cwd);
    assert.ok(first.compactSnapshot.entries.some(entry => entry.provider === "codex"));
    assert.deepEqual(first.entries, []);
    const hash = first.snapshotHash;
    assert.ok(hash);
    for (const condition of [{ ifNoneMatch: hash }, { knownHashes: ["other", hash] }]) {
      const cached = await owner.rpc(get, { cwd, ...condition });
      assert.equal(cached.notModified, true);
      assert.equal(cached.compactSnapshot, undefined);
      assert.equal(cached.snapshotHash, hash);
    }
    const legacy = await rpc(get, { cwd, ifNoneMatch: hash });
    assert.ok(legacy.entries.some(entry => entry.provider === "codex"));
    assert.equal(legacy.compactSnapshot, undefined);
    const { subscriptionId } = await owner.rpc("session.events.set_subscription.request", {
      events: ["providers_snapshot_update"],
    });
    assert.ok(subscriptionId);
    const refreshed = await owner.rpc("refresh_providers_snapshot_request", { cwd, providers: ["codex"] });
    assert.equal(refreshed.acknowledged, true);
    const { payload } = await owner.take(x => x.message?.type === "providers_snapshot_update");
    assert.equal(payload.subscriptionId, subscriptionId);
    assert.equal(payload.snapshotHash, hash);
    assert.equal(payload.compactSnapshot, undefined);
    assert.deepEqual(payload.entries, []);
    assert.equal((await owner.rpc(get, {})).cwd, undefined);
    console.log("PASS: per-socket provider catalog, two cache validators and scoped reference update.");
  } finally {
    owner.close();
  }
}

export async function queueContract({ listen, hello, cwd, workspaceId, cli }) {
  let owner = await connection(listen, hello);
  const other = await connection(listen, hello);
  try {
    const directories = await owner.rpc("fetch_agents_request", { subscribe: {} });
    const workspaces = await owner.rpc("fetch_workspaces_request", { subscribe: {} });
    assert.ok(directories.subscriptionId && workspaces.subscriptionId);
    const created = await other.rpc("workspace.create.request", { source: { kind: "directory", path: cwd }, title: "Socket fixture" });
    const belongsTo = (type, id) => x => x.message?.type === type && x.message.payload.subscriptionId === id;
    const workspaceEvent = await owner.take(belongsTo("workspace_update", workspaces.subscriptionId));
    assert.equal(workspaceEvent.payload.workspace.id, created.workspace.id);
    await owner.rpc("subscription.release.request", { subscriptionId: workspaces.subscriptionId });
    const { agent } = await owner.rpc("agent.create.request", { config: { cwd, provider: "codex" }, workspaceId });
    const agentId = agent.id;
    const announced = await owner.take(belongsTo("agent_update", directories.subscriptionId));
    assert.equal(announced.payload.agent.id, agentId);
    const timeline = await owner.rpc("agent.timeline.set_subscription.request", { agentIds: [agentId] });
    assert.ok(timeline.subscriptionId && timeline.subscriptionId !== directories.subscriptionId);
    const args = { agentId };
    const sync = extra => owner.rpc("agent.queue.sync.request", { args, ...extra });
    const send = (text, activeTurnBehavior, messageId = randomUUID()) =>
      other.rpc("send_agent_message_request", { agentId, text, activeTurnBehavior, messageId });
    const withdraw = messageId => other.rpc("agent.queue.withdraw.request", { agentId, messageId });
    const promote = (messageId, activeTurnBehavior) =>
      other.rpc("agent.queue.promote.request", { agentId, messageId, activeTurnBehavior });
    const history = () => other.rpc("fetch_agent_timeline_request", { agentId });
    const start = async () => {
      const active = await send("hold", "queue");
      const started = performance.now();
      let last;
      while (performance.now() - started < 15000) {
        last = (await history()).entries.at(-1)?.item;
        if (last?.type === "assistant_message" && last.text === "hold") {
          console.log(`Held turn observed after ${Math.round(performance.now() - started)} ms.`);
          return active;
        }
        await delay(50);
      }
      throw new Error(`Synthetic Codex failed to start a held turn; last item: ${last?.type ?? "none"}`);
    };
    const active = await start();
    const streamed = await owner.take(belongsTo("agent_stream", timeline.subscriptionId));
    assert.equal(streamed.payload.agentId, agentId);
    await owner.rpc("subscription.release.request", { subscriptionId: timeline.subscriptionId });
    assert.equal((await withdraw(active.messageId)).reason, "already_dispatching");
    const initial = await sync({ subscribe: {} });
    const subscriptionId = initial.subscriptionId;
    assert.equal(initial.sync.reason, "no_cursor");
    assert.deepEqual(initial.snapshot.items, []);
    const cursor = { epoch: initial.sync.epoch, afterSeq: initial.sync.headSeq };
    assert.equal((await sync({ sync: cursor })).sync.mode, "changes");
    const clientId = randomUUID();
    const queued = await send("remove me", "queue", clientId);
    assert.equal(queued.messageId, clientId);
    assert.equal(queued.deliveryStatus, "queued");
    const admitted = await owner.update();
    assert.equal(admitted.subscriptionId, subscriptionId);
    assert.equal(admitted.prevSeq, cursor.afterSeq);
    assert.equal(admitted.event.upserts[0].value.id, queued.messageId);
    assert.equal(admitted.event.upserts[0].value.text, "remove me");
    assert.equal((await sync({ sync: cursor })).sync.reason, "cursor_expired");
    assert.equal((await sync({ sync: { epoch: "old", afterSeq: 1 } })).sync.reason, "epoch_changed");
    const withdrawn = await withdraw(queued.messageId);
    assert.equal(withdrawn.withdrawn, true);
    assert.equal(withdrawn.item.id, clientId);
    assert.equal(withdrawn.item.text, "remove me");
    assert.equal((await owner.update()).event.removals[0].id, queued.messageId);
    assert.equal((await withdraw(queued.messageId)).reason, "not_found");
    await other.rpc("subscription.release.request", { subscriptionId });
    const held = await send("review after stop", "queue");
    assert.equal((await owner.update()).event.upserts[0].value.id, held.messageId);
    await other.rpc("cancel_agent_request", { agentId });
    cli("wait", agentId);
    const paused = await owner.update();
    assert.equal(paused.event.meta.held, true);
    assert.equal(paused.event.upserts[0].value.held, true);
    other.noUpdates();
    owner.close();
    owner = await connection(listen, hello);
    const restored = await sync({ subscribe: {}, sync: cursor });
    assert.notEqual(restored.subscriptionId, subscriptionId);
    assert.equal(restored.snapshot.items[0].value.held, true);
    await owner.rpc("subscription.release.request", { subscriptionId: restored.subscriptionId });
    assert.equal((await promote(held.messageId, "steer")).promoted, true);
    cli("wait", agentId);
    assert.deepEqual((await sync()).snapshot.items, []);
    owner.noUpdates();

    await start();
    const steerId = randomUUID();
    const steer = await send("use the new direction", "steer", steerId);
    assert.equal(steer.deliveryStatus, undefined);
    assert.equal((await send("use the new direction", "steer", steerId)).messageId, steer.messageId);
    cli("wait", agentId);
    await start();
    const next = await send("replace the current turn", "queue");
    assert.equal((await promote(next.messageId, "interrupt")).promoted, true);
    cli("wait", agentId);
    const entries = (await history()).entries.map(x => x.item);
    assert.equal(entries.filter(x => x.clientMessageId === steerId).length, 1);
    assert.equal(entries.filter(x => x.text === "use the new direction").length, 1);
    assert.equal(entries.filter(x => x.text === "remove me").length, 0);
    assert.equal(entries.at(-1).text, "replace the current turn");
    assert.deepEqual((await sync()).snapshot.items, []);
    for (let i = 0; i < 32; i++) assert.equal((await sync({ subscribe: {} })).error, null);
    assert.match((await sync({ subscribe: {} })).error, /limit/);
    console.log("PASS: bounded queue subscriptions, cursors, withdrawal, stop, recovery, steer and interrupt.");
  } finally {
    owner.close();
    other.close();
  }
}
