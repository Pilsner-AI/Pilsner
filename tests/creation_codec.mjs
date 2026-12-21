#!/usr/bin/env node
// Exercises actual create calls with each pinned SDK after the fixture restarts.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, checkout] = process.argv.slice(2);
const token = process.env.CREATION_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && checkout && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const types = new Set(["workspace.create.request", "agent.create.request",
  "creation.subscribe.request", "subscription.release.request"]);

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const requests = new Map();
  const replies = new Map();
  const pending = new Map();
  const updates = [];
  let liveSocket;
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (types.has(frame.message?.type)) requests.set(frame.message.requestId, frame);
      }
      return super.send(data, ...args);
    }
  }
  const newClient = () => new DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => token, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory: url => {
      const socket = new Socket(url, { handshakeTimeout: 5000 });
      liveSocket = socket;
      socket.on("message", (data, binary) => {
        if (binary) return;
        const frame = JSON.parse(data.toString());
        const message = frame.message;
        const requestId = message?.payload?.requestId;
        if (requests.has(requestId)) replies.set(requestId, frame);
        if (message?.type === "workspace.create.update" || message?.type === "agent.create.update")
          updates.push(frame);
        pending.get(requestId)?.resolve();
      });
      return socket;
    },
  });

  const workspaceId = "wks_" + randomUUID().replaceAll("-", "").slice(0, 16);
  const agentId = randomUUID();
  const workspace = {
    workspaceId, idempotencyKey: randomUUID(), title: "SDK receipt workspace",
    source: { kind: "directory", path: checkout },
  };
  const agent = {
    workspaceId, agentId, idempotencyKey: randomUUID(),
    provider: "codex", cwd: checkout, title: "SDK receipt agent",
  };

  function verifyCreate(kind, input) {
    const matches = [...requests.values()].filter(({ message }) =>
      message.type === kind + ".create.request" && message.idempotencyKey === input.idempotencyKey);
    assert.equal(matches.length, 1);
    const request = WSInboundMessageSchema.parse(matches[0]).message;
    assert.equal(request[kind + "Id"], input[kind + "Id"]);
    assert.equal(request.subscribe, true);
    const reply = WSOutboundMessageSchema.parse(replies.get(request.requestId)).message;
    assert.equal(reply.type, kind + ".create.response");
    assert.equal(reply.payload.requestId, request.requestId);
    assert.equal(reply.payload.error, null);
    assert.equal(reply.payload[kind].id, input[kind + "Id"]);
    return reply.payload.creation;
  }

  function verifyEvents(events, kind, input, completed) {
    assert.ok(events.some(event => event.phase !== "completed"), "SDK did not report live creation progress");
    assert.equal(events.at(-1).phase, "completed");
    assert.equal(events.at(-1).revision, completed.revision);
    assert.ok(events.every((event, i) => event.kind === kind &&
      event.idempotencyKey === input.idempotencyKey &&
      (i === 0 || event.revision > events[i - 1].revision)));
    assert.ok(updates.some(raw => {
      const message = WSOutboundMessageSchema.parse(raw).message;
      return message.type === kind + ".create.update" &&
        message.payload.idempotencyKey === input.idempotencyKey;
    }));
  }

  async function snapshot(kind, key) {
    const requestId = randomUUID();
    const waiter = Promise.withResolvers();
    pending.set(requestId, waiter);
    const timer = setTimeout(() => waiter.reject(new Error("Creation snapshot timed out")), 10_000);
    try {
      const frame = WSInboundMessageSchema.parse({ type: "session", message: {
        type: "creation.subscribe.request", requestId, kind, idempotencyKey: key, subscribe: false,
      } });
      liveSocket.send(JSON.stringify(frame));
      await waiter.promise;
      const reply = WSOutboundMessageSchema.parse(replies.get(requestId)).message;
      assert.equal(reply.type, "creation.subscribe.response");
      assert.equal(reply.payload.requestId, requestId);
      assert.equal(reply.payload.error, null);
      assert.equal(reply.payload.subscriptionId, undefined);
      return reply.payload.snapshot;
    } finally {
      clearTimeout(timer);
      pending.delete(requestId);
    }
  }

  let client = newClient();
  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.creationLifecycle, true);
    assert.equal(await snapshot("workspace", randomUUID()), null);

    const workspaceEvents = [];
    const createdWorkspace = await client.createWorkspace({
      ...workspace, onEvent: event => workspaceEvents.push(event),
    });
    assert.equal(createdWorkspace.workspace.id, workspaceId);
    const workspaceReceipt = verifyCreate("workspace", workspace);
    verifyEvents(workspaceEvents, "workspace", workspace, workspaceReceipt);

    const agentEvents = [];
    const createdAgent = await client.createAgent({ ...agent, onEvent: event => agentEvents.push(event) });
    assert.equal(createdAgent.id, agentId);
    const agentReceipt = verifyCreate("agent", agent);
    verifyEvents(agentEvents, "agent", agent, agentReceipt);

    await client.close();
    client = newClient();
    await client.connect();
    assert.deepEqual(await snapshot("workspace", workspace.idempotencyKey), workspaceReceipt);
    assert.deepEqual(await snapshot("agent", agent.idempotencyKey), agentReceipt);
    assert.equal((await client.createWorkspace(workspace)).workspace.id, workspaceId);
    assert.equal((await client.createAgent(agent)).id, agentId);
    assert.ok((await client.createWorkspace({ ...workspace, title: "Conflicting title" })).error);
    await assert.rejects(client.createAgent({ ...agent, title: "Conflicting agent title" }));
    console.log("PASS: " + label + " SDK creation callbacks, reconnect snapshots, replay and conflicts");
  } finally {
    await client.close();
  }
});
