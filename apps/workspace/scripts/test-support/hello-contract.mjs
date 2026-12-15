import assert from "node:assert/strict";
import { once } from "node:events";
import { WebSocket } from "ws";
import { WSOutboundMessageSchema } from "../../packages/protocol/dist/messages.js";

export async function helloContract(listen, hello) {
  async function exchange(input, duplicate = false) {
    const socket = new WebSocket("ws://" + listen + "/ws");
    const frames = [];
    const timer = setTimeout(() => socket.terminate(), 5000);
    socket.on("message", data => {
      frames.push(WSOutboundMessageSchema.parse(JSON.parse(data)));
      if (duplicate && frames.length === 1) socket.send(JSON.stringify(input));
    });
    try {
      await once(socket, "open");
      const closed = once(socket, "close");
      socket.send(JSON.stringify(input));
      const [code, reason] = await closed;
      return { frames, code, reason: reason.toString() };
    } finally {
      clearTimeout(timer);
      socket.terminate();
    }
  }
  const { auth, ...bare } = hello;
  const closed = await exchange(bare);
  assert.deepEqual(closed, { code: 4401, reason: "Password required", frames: [] });
  const invalid = await exchange({ ...bare, clientId: "  " });
  assert.equal(invalid.code, 4002);
  assert.equal(invalid.frames.length, 0);
  const version = await exchange({ ...hello, protocolVersion: 0 });
  assert.equal(version.code, 4003);
  assert.deepEqual(version.frames, [{ type: "hello.rejected", reason: "incompatible_protocol", accepts: [] }]);
  const old = await exchange({ ...bare, capabilities: { hello_rejection: true } });
  assert.equal(old.code, 4401);
  assert.deepEqual(old.frames, [{ type: "hello.rejected", reason: "password_required", accepts: [] }]);
  const scoped = { ...bare, auth, sessionPermissions: [] };
  const legacy = await exchange(scoped);
  assert.equal(legacy.frames[0].reason, "incompatible_protocol");
  const modern = await exchange({ ...scoped, capabilities: { evolvable_hello_rejection: true } });
  assert.equal(modern.code, 4401);
  assert.deepEqual(modern.frames, [{ type: "hello.rejected", reason: "unsupported_session", accepts: [] }]);
  const repeated = await exchange(hello, true);
  assert.equal(repeated.frames.length, 1);
  assert.equal(repeated.frames[0].message.payload.status, "server_info");
  assert.equal(repeated.frames[0].message.payload.localCredentialAuth, true);
  assert.equal(repeated.code, 4002);
  assert.equal(repeated.reason, "Unexpected hello");
  // A direct frame may exceed the WebSocket library's default 16 MiB limit.
  const large = new WebSocket("ws://" + listen + "/ws");
  const timer = setTimeout(() => large.terminate(), 8000);
  try {
    await once(large, "open");
    large.send(JSON.stringify(hello));
    const [welcome] = await once(large, "message");
    assert.equal(WSOutboundMessageSchema.parse(JSON.parse(welcome)).message.payload.status, "server_info");
    large.send(JSON.stringify({ type: "ping", padding: "x".repeat(17 * 1024 * 1024) }));
    const reply = await Promise.race([
      once(large, "message"),
      once(large, "close").then(() => { throw new Error("Lost large frame"); }),
    ]);
    assert.equal(JSON.parse(reply[0]).type, "pong");
  } finally {
    clearTimeout(timer);
    large.terminate();
  }
  console.log("PASS: legacy close, negotiated rejections, invalid version, restricted session and duplicate hello.");
}
