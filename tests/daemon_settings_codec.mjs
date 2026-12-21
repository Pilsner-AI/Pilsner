#!/usr/bin/env node
// Run with daemon_settings_journey.py against a disposable Pilsner owner.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen] = process.argv.slice(2);
const token = process.env.SETTINGS_FIXTURE_TOKEN;
const secrets = JSON.parse(process.env.SETTINGS_FIXTURE_PRIVATE ?? "[]");
assert.ok(deps && release && main && listen && token && secrets.length);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
const read = "get_daemon_config";
const write = "set_daemon_config";
const changed = "daemon_config_changed";

function safe(value) {
  const data = JSON.stringify(value);
  assert.ok(![...secrets, token].some(s => data.includes(s)), "Settings wire exposed private values");
  assert.ok(!["command", "args", "env", "passwordVerifier", "passwordFile", "envOverrides"]
    .some(key => data.includes(JSON.stringify(key))), "Settings wire exposed private fields");
}

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  function connectable() {
    const requests = new Map();
    const received = new Map();
    const updates = [];
    const delivered = [];
    let hello;
    class Socket extends WebSocket {
      send(data, ...args) {
        if (typeof data === "string") {
          const frame = JSON.parse(data);
          const message = frame.message;
          if ([read + "_request", write + "_request"].includes(message?.type)) {
            requests.set(message.requestId, frame);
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
          const payload = frame.message?.payload;
          if (payload?.status === "server_info") hello ??= frame;
          if (payload?.status === changed) updates.push(frame);
          if (requests.has(payload?.requestId)) received.set(payload.requestId, frame);
        });
        return socket;
      },
    });
    client.on("status", ({ payload }) => {
      if (payload.status === changed) delivered.push(payload);
    });

    async function send(kind, fields, call, { reject = undefined } = {}) {
      const id = randomUUID();
      let result;
      if (reject) await assert.rejects(call(id), error => error.code === reject);
      else result = await call(id);
      const request = WSInboundMessageSchema.parse(requests.get(id)).message;
      assert.deepEqual(request, { type: kind + "_request", requestId: id, ...fields });
      const frame = received.get(id);
      assert.ok(frame, "Missing correlated settings reply");
      safe(frame);
      const reply = WSOutboundMessageSchema.parse(frame).message;
      assert.equal(reply.payload.requestId, id);
      if (reject) {
        assert.equal(reply.type, "rpc_error");
        assert.equal(reply.payload.requestType, kind + "_request");
        assert.equal(reply.payload.code, reject);
        assert.ok(reply.payload.error);
      } else {
        assert.equal(reply.type, kind + "_response");
        assert.deepEqual(reply.payload, result);
      }
      return result?.config;
    }

    return {
      client,
      async setup() {
        await client.connect();
        const rawFeatures = hello?.message.payload.features;
        safe(hello);
        assert.equal(rawFeatures?.pilsnerDaemonSettings, true);
        const parsedFeatures = client.getLastServerInfoMessage()?.features;
        assert.equal(parsedFeatures?.agentProfiles, true);
        assert.equal(parsedFeatures?.idleRuntimeCleanupSetting, true);
        assert.equal(parsedFeatures?.pilsnerDaemonSettings, undefined);
        const subscription = client.observeEvents(["status." + changed]);
        await subscription.ready;
        return subscription;
      },
      get: () => send(read, {}, id => client.getDaemonConfig(id)),
      patch: (config, options) => send(write, { config }, id => client.patchDaemonConfig(config, id), options),
      async expectUpdate(config) {
        for (let attempt = 0; attempt < 100 && (!updates.length || !delivered.length); attempt++) {
          await delay(50);
        }
        assert.equal(updates.length, 1, "Expected one raw update to this owner");
        assert.equal(delivered.length, 1, "Expected one decoded update to this SDK");
        const frame = updates.shift();
        safe(frame);
        const message = WSOutboundMessageSchema.parse(frame).message;
        assert.equal(message.type, "status");
        assert.deepEqual(message.payload, delivered.shift());
        assert.deepEqual(message.payload.config, config);
      },
    };
  }

  const writer = connectable();
  const observer = connectable();
  try {
    const writerSubscription = await writer.setup();
    const observerSubscription = await observer.setup();
    const original = await writer.get();
    assert.deepEqual(await observer.get(), original);
    const model = "sdk-model-" + label;
    const profile = { id: "sdk-settings-" + label, name: "SDK fixture " + label, provider: "codex", model };
    const patch = {
      idleRuntimeCleanup: !original.idleRuntimeCleanup,
      agentProfiles: [profile],
      providers: {
        codex: {
          enabled: !original.providers.codex.enabled,
          shownModels: [model],
          additionalModels: [{ id: model, label: "SDK fixture model" }],
        },
      },
    };
    await writer.patch({ unknownSettingsFixture: true }, { reject: "invalid_request" });
    assert.deepEqual(await observer.get(), original);
    const saved = await writer.patch(patch);
    assert.equal(saved.idleRuntimeCleanup, patch.idleRuntimeCleanup);
    assert.deepEqual(saved.agentProfiles, patch.agentProfiles);
    for (const [key, value] of Object.entries(patch.providers.codex)) {
      assert.deepEqual(saved.providers.codex[key], value);
    }
    await Promise.all([writer.expectUpdate(saved), observer.expectUpdate(saved)]);
    assert.deepEqual(await observer.get(), saved);
    await observerSubscription.release();
    await writerSubscription.release();
    console.log("PASS: " + label + " SDK sanitized settings, accepted patch, correlated rejection and owner change events");
  } finally {
    await Promise.all([writer.client.close(), observer.client.close()]);
  }
});
