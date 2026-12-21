#!/usr/bin/env node
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen] = process.argv.slice(2);
const credential = process.env.SKILLS_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && credential);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);

const prefix = "agent.skills.";
const catalog = ["pilsner", "pilsner-advisor", "pilsner-committee", "pilsner-handoff", "pilsner-help"];
const [advisor, committee] = catalog.slice(1);
const selection = (...skills) => ({ mode: "custom", skills });

await withPinnedClients(deps, release, main, async (
  label, { DaemonClient, WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const outbound = [];
  const inbound = new Map();
  class Socket extends WebSocket {
    send(data, ...args) {
      if (typeof data === "string") {
        const frame = JSON.parse(data);
        if (frame.message?.type?.startsWith(prefix)) outbound.push(frame);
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
        const req = frame.message?.payload?.requestId;
        if (frame.message?.type?.startsWith(prefix) && req) inbound.set(req, frame);
      });
      return socket;
    },
  });

  async function check(action, call, fields = {}) {
    const n = outbound.length;
    const result = await call();
    assert.equal(outbound.length, n + 1);
    const req = WSInboundMessageSchema.parse(outbound[n]).message;
    const resp = WSOutboundMessageSchema.parse(inbound.get(req.requestId)).message;
    assert.equal(req.type, prefix + action + ".request");
    for (const [key, value] of Object.entries(fields)) assert.deepEqual(req[key], value);
    assert.equal(resp.type, prefix + action + ".response");
    assert.equal(resp.payload.requestId, req.requestId);
    for (const [key, value] of Object.entries(resp.payload))
      if (key !== "requestId") assert.deepEqual(result[key], value);
    if (action !== "import_legacy_selection") assert.deepEqual(result.available, catalog);
    return result;
  }

  try {
    await client.connect();
    assert.equal(client.getLastServerInfoMessage()?.features?.skillManagement, true);
    const initial = await check("get_status", () => client.getAgentSkillsStatus());
    assert.equal(initial.state, "not-installed");
    assert.deepEqual(initial.installed, []);
    const ignored = selection("paseo-help");
    const imported = await check("import_legacy_selection", () => client.importLegacyAgentSkillsSelection(ignored),
      { selection: ignored });
    assert.equal(imported.imported, false);
    assert.deepEqual(imported.selection, initial.selection);

    const two = selection(advisor, committee);
    const installed = await check("save_selection", () => client.saveAgentSkillsSelection(two), { selection: two });
    assert.deepEqual(installed.installed, two.skills);
    assert.equal(installed.state, "up-to-date");
    assert.equal(installed.confirmationRequired, null);

    const one = selection(advisor);
    const preview = await check("save_selection", () => client.saveAgentSkillsSelection(one), { selection: one });
    assert.deepEqual(preview.confirmationRequired, { removals: [committee] });
    assert.deepEqual(preview.selection, two);
    const confirmed = await check("save_selection", () => client.saveAgentSkillsSelection(one, [committee]),
      { selection: one, confirmedRemovals: [committee] });
    assert.equal(confirmed.confirmationRequired, null);
    assert.deepEqual(confirmed.installed, one.skills);

    const reconciled = await check("reconcile", () => client.reconcileAgentSkills());
    assert.equal(reconciled.state, "up-to-date");
    assert.deepEqual(reconciled.ops, []);
    const removed = await check("uninstall", () => client.uninstallAgentSkills());
    assert.equal(removed.state, "not-installed");
    assert.deepEqual(removed.installed, []);
    assert.deepEqual(removed.selection, one);
    console.log("PASS: " + label + " SDK skill status, selection, confirmation, reconcile, import, and uninstall");
  } finally {
    await client.close();
  }
});
