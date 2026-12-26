import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, modern, listen, database] = process.argv.slice(2);
const credential = process.env.FIXTURE_LOCAL_CREDENTIAL;
assert.ok(credential && /^127\.0\.0\.1:\d+$/.test(listen));
const db = new DatabaseSync(database, { readOnly: true });
function rows() {
  return db.prepare("SELECT preferences, length(sealed) AS size FROM mobile_push_registrations").all();
}

try {
  await withPinnedClients(deps, old, modern, async (label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket) => {
    const token = "ExpoPushToken[fixture_" + randomUUID() + "]";
    const sent = [];
    const received = [];
    const issues = [];
    class Wire extends WebSocket {
      send(data, ...args) {
        if (typeof data === "string") {
          const raw = JSON.parse(data);
          if (["register_push_token", "push.unregister.request"].includes(raw.message?.type)) {
            const parsed = WSInboundMessageSchema.safeParse(raw);
            if (!parsed.success) issues.push(raw.message.type);
            else sent.push(parsed.data.message);
          }
        }
        return super.send(data, ...args);
      }
    }
    function client(type, id = randomUUID()) {
      return new DaemonClient({
        url: "ws://" + listen + "/ws", clientId: id, clientType: type,
        localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
        logger: { debug() {}, info() {}, warn() {}, error() {} },
        webSocketFactory: (url) => {
          const socket = new Wire(url, { handshakeTimeout: 5000 });
          socket.on("message", (data, binary) => {
            if (binary) return;
            const text = data.toString();
            if (text.includes(token)) issues.push("reflected fixture token");
            const raw = JSON.parse(text);
            if (!["status", "push.unregister.response", "rpc_error"].includes(raw.message?.type)) return;
            const parsed = WSOutboundMessageSchema.safeParse(raw);
            if (!parsed.success) issues.push(raw.message.type);
            else received.push(parsed.data.message);
          });
          return socket;
        },
      });
    }
    const features = () => received.findLast(frame => frame.type === "status" && frame.payload.status === "server_info")?.payload.features;
    const id = randomUUID();
    let phone = client("mobile", id);
    let stranger;
    let browser;
    try {
      await phone.connect();
      await phone.ping();
      assert.equal(features()?.pushNotificationPreferences, true);
      assert.equal(features()?.pushTokenRevocation, true);
      phone.registerPushToken(token, {
        enabled: false,
        events: { agentPermission: true, agentError: true, terminalNeedsInput: true, terminalFinished: true, agentFinished: false },
        plugins: { enabled: true, muted: ["fixture.plugin"] },
      });
      await phone.ping();
      const [saved] = rows();
      assert.equal(rows().length, 1);
      assert.ok(saved.size > token.length);
      const prefs = JSON.parse(saved.preferences);
      assert.equal(prefs.enabled, false);
      assert.equal(prefs.events.terminalFinished, true);
      assert.deepEqual(prefs.plugins.muted, ["fixture.plugin"]);
      await phone.close();
      phone = client("mobile", id);
      await phone.connect();
      phone.registerPushToken(token);
      await phone.ping();
      assert.deepEqual(JSON.parse(rows()[0].preferences), prefs, "renewal retains preferences");

      stranger = client("mobile");
      await stranger.connect();
      await stranger.unregisterPushToken(token);
      assert.equal(rows().length, 1, "unrelated mobile client cannot unregister");
      browser = client("browser");
      await browser.connect();
      await browser.ping();
      assert.notEqual(features()?.pushTokenRevocation, true);
      browser.registerPushToken("ExpoPushToken[browser_fixture]");
      await browser.ping();
      assert.equal(rows().length, 1);
      assert.ok(received.some(frame => frame.type === "rpc_error"), "browser must be denied");
      await assert.rejects(browser.unregisterPushToken(token), /unavailable/);
      assert.equal(rows().length, 1);

      await phone.unregisterPushToken(token);
      await phone.unregisterPushToken(token);
      assert.equal(rows().length, 0);
      const unregisters = sent.filter(frame => frame.type === "push.unregister.request");
      assert.equal(unregisters.length, 4);
      for (const [i, request] of unregisters.entries()) {
        const expected = i === 1 ? "rpc_error" : "push.unregister.response";
        assert.ok(received.some(frame => frame.type === expected && frame.payload.requestId === request.requestId));
      }
      assert.deepEqual(issues, []);
      console.log("PASS: frozen " + label + " mobile push registration, renewal, ownership and revocation");
    } finally {
      await Promise.all([phone.close(), stranger?.close(), browser?.close()]);
    }
  });
} finally {
  db.close();
}
