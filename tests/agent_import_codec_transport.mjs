import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";

export function recordingClient(sdk, WebSocket, listen, credential) {
  const inbound = [];
  const outbound = [];
  let socket;
  const client = new sdk.DaemonClient({
    url: "ws://" + listen + "/ws", clientId: randomUUID(), clientType: "browser",
    localCredential: () => credential, reconnect: { enabled: false }, livenessHeartbeat: false,
    logger: { debug() {}, info() {}, warn() {}, error() {} },
    webSocketFactory(url) {
      socket = new WebSocket(url, { handshakeTimeout: 5000 });
      socket.on("message", (data, binary) => {
        if (!binary) inbound.push(JSON.parse(data.toString()));
      });
      const send = socket.send.bind(socket);
      socket.send = (data, ...args) => {
        if (typeof data === "string") outbound.push(JSON.parse(data));
        return send(data, ...args);
      };
      return socket;
    },
  });

  async function response(kind, filter, after) {
    const until = performance.now() + 10_000;
    while (performance.now() < until) {
      const frame = inbound.slice(after).find((frame) =>
        frame.message?.type === kind && filter(frame.message.payload));
      if (frame) return sdk.WSOutboundMessageSchema.parse(frame).message.payload;
      await delay(10);
    }
    assert.fail("Missing codec-valid " + kind);
  }

  async function call(inKind, outKind, request, expectedFields, failure) {
    const afterSend = outbound.length;
    const afterReceive = inbound.length;
    let value;
    if (failure) await assert.rejects(request, failure);
    else value = await request();
    const sent = outbound.slice(afterSend).filter((entry) => entry.message?.type === inKind);
    assert.equal(sent.length, 1, "SDK sent unexpected number of operation frames");
    const decoded = sdk.WSInboundMessageSchema.parse(sent[0]).message;
    assert.equal(decoded.type, inKind);
    assert.ok(decoded.requestId);
    for (const [key, expected] of Object.entries(expectedFields))
      assert.deepEqual(decoded[key], expected);
    const payload = await response(outKind, (p) => p.requestId === decoded.requestId, afterReceive);
    assert.equal(payload.requestId, decoded.requestId);
    return { value, payload, sent: sent[0], afterReceive };
  }

  async function replay(frame, kind) {
    const after = inbound.length;
    socket.send(JSON.stringify(frame));
    return response(kind, (p) => p.requestId === frame.message.requestId, after);
  }

  return { client, call, replay, response };
}
