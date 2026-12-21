#!/usr/bin/env node
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, providerId, portArg] = process.argv.slice(2);
const credential = process.env.EXPOSURE_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && providerId && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const port = Number(portArg);
assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);

const LIST = "tunnel.exposures.list";
const OPEN = "tunnel.exposure.open";
const CLOSE = "tunnel.exposure.close";
const CHANGE = "tunnel.exposure.changed";
const RELEASE = "subscription.release";

await withPinnedClients(deps, release, main, async (
  label, { WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  // Neither pin exposes these methods on DaemonClient. Parse the actual frames
  // with each frozen contract and send them through independent sockets.
  function peer() {
    const socket = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
    const queue = [];
    let transportError;
    socket.once("open", () => socket.send(JSON.stringify({
      type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "browser",
      auth: { kind: "localCredential", token: credential },
    })));
    socket.on("message", (raw, binary) => {
      if (!binary) queue.push(JSON.parse(raw.toString()));
    });
    socket.on("error", error => { transportError = error; });
    async function read(predicate) {
      const deadline = Date.now() + 15_000;
      while (Date.now() < deadline) {
        if (transportError) throw transportError;
        const index = queue.findIndex(predicate);
        if (index !== -1) return queue.splice(index, 1)[0];
        if (socket.readyState === WebSocket.CLOSED) throw new Error("Fixture socket closed");
        await delay(10);
      }
      throw new Error("Missing tunnel exposure response or event");
    }
    async function ready() {
      const hello = await read(frame =>
        frame.message?.type === "status" && frame.message.payload?.status === "server_info");
      assert.equal(hello.message.payload.features.tunnelExposures, true);
    }
    async function call(method, fields, response = method + ".response") {
      const requestId = randomUUID();
      const frame = { type: "session", message: { type: method + ".request", requestId, ...fields } };
      WSInboundMessageSchema.parse(frame);
      socket.send(JSON.stringify(frame));
      const reply = await read(value => value.message?.payload?.requestId === requestId);
      const parsed = WSOutboundMessageSchema.parse(reply).message;
      assert.equal(parsed.type, response);
      assert.equal(parsed.payload.requestId, requestId);
      return parsed.payload;
    }
    async function changed(subscriptionId, id, state) {
      for (;;) {
        const raw = await read(frame => frame.message?.type === CHANGE);
        const parsed = WSOutboundMessageSchema.parse(raw).message;
        const exposure = parsed.payload.exposure;
        assert.equal(parsed.payload.subscriptionId, subscriptionId);
        assert.equal(exposure.id, id);
        if (exposure.state === state) return exposure;
        assert.equal(exposure.state, "connecting");
        assert.equal(state, "ready");
      }
    }
    return { socket, ready, call, changed };
  }

  const observer = peer();
  const control = peer();
  try {
    await Promise.all([observer.ready(), control.ready()]);
    const selection = await observer.call(LIST, { observe: true });
    assert.deepEqual(selection.exposures, []);
    assert.ok(selection.subscriptionId);
    const target = { host: "127.0.0.1", port };
    const presentation = { label: "Pinned preview", slug: "pinned" };
    const rejected = await control.call(OPEN, {
      providerId, ...target, host: "localhost",
    }, "rpc_error");
    assert.equal(rejected.requestType, OPEN + ".request");
    assert.ok(rejected.error);
    const { exposure } = await control.call(OPEN, {
      providerId, ...target, ...presentation, id: "untrusted-client-id",
    });
    assert.match(exposure.id, /^exp_/);
    assert.equal(exposure.state, "connecting");
    assert.equal(exposure.providerId, providerId);
    assert.deepEqual(exposure.target, { ...target, ...presentation });

    const ready = await observer.changed(selection.subscriptionId, exposure.id, "ready");
    assert.equal(ready.stability, "ephemeral");
    assert.match(ready.url, /^https:\/\/[a-z0-9-]+\.trycloudflare\.com$/);
    assert.deepEqual((await control.call(LIST, { observe: false })).exposures, [ready]);
    const closed = await control.call(CLOSE, { exposureId: exposure.id });
    assert.equal(closed.exposureId, exposure.id);
    assert.equal(closed.closed, true);
    await observer.changed(selection.subscriptionId, exposure.id, "closed");
    assert.equal((await control.call(CLOSE, { exposureId: exposure.id })).closed, false);
    assert.deepEqual((await control.call(LIST, { observe: false })).exposures, []);
    assert.equal((await observer.call(RELEASE, {
      subscriptionId: selection.subscriptionId,
    })).subscriptionId, selection.subscriptionId);
    console.log("PASS: " + label + " frozen exposure list, open, change, close, and release codecs");
  } finally {
    observer.socket.close();
    control.socket.close();
  }
});
