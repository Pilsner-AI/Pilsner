#!/usr/bin/env node
// Parse actual legacy frames with each pinned SDK's protocol codec.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, listen, cwd] = process.argv.slice(2);
const token = process.env.EDITOR_FIXTURE_CREDENTIAL;
assert.ok(deps && release && main && listen && cwd && token);
assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);

await withPinnedClients(deps, release, main, async (
  label, { WSInboundMessageSchema, WSOutboundMessageSchema }, WebSocket,
) => {
  const socket = new WebSocket("ws://" + listen + "/ws", { handshakeTimeout: 5000 });
  const pending = new Map();
  const status = Promise.withResolvers();
  socket.once("error", status.reject);
  socket.on("message", (data, binary) => {
    if (binary) return;
    const message = JSON.parse(data.toString()).message;
    if (message?.type === "status" && message.payload.status === "server_info") status.resolve();
    pending.get(message?.payload?.requestId)?.(JSON.parse(data.toString()));
  });
  async function call(name, fields = {}) {
    const requestId = randomUUID();
    const response = Promise.withResolvers();
    pending.set(requestId, response.resolve);
    const timer = setTimeout(() => response.reject(new Error("Missing editor reply")), 10_000);
    try {
      const inbound = WSInboundMessageSchema.parse({
        type: "session", message: { type: name + "_request", requestId, ...fields },
      });
      socket.send(JSON.stringify(inbound));
      const raw = await response.promise;
      const outbound = WSOutboundMessageSchema.parse(raw).message;
      assert.equal(outbound.type, name + "_response");
      assert.equal(outbound.payload.requestId, requestId);
      assert.ok(!JSON.stringify(raw).includes(cwd));
      return outbound.payload;
    } finally {
      pending.delete(requestId);
      clearTimeout(timer);
    }
  }
  try {
    await once(socket, "open");
    socket.send(JSON.stringify({
      type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "browser",
      auth: { kind: "localCredential", token },
    }));
    const timeout = setTimeout(() => status.reject(new Error("Missing editor host hello")), 5000);
    try {
      await status.promise;
    } finally {
      clearTimeout(timeout);
    }
    const list = await call("list_available_editors");
    assert.equal(list.error, null);
    assert.deepEqual(list.editors, [{ id: "vscode", label: "Visual Studio Code" }]);
    const denied = await call("open_in_editor", { editorId: "vscode", cwd, path: "../private" });
    assert.ok(denied.error);
    const opened = await call("open_in_editor", { editorId: "vscode", cwd, path: "valid.txt" });
    assert.equal(opened.error, null);
    console.log("PASS: " + label + " pinned editor list, open and refusal frames");
  } finally {
    socket.close();
  }
});
