import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const { WSInboundMessageSchema, WSOutboundMessageSchema } =
  await import(pathToFileURL(resolve(process.argv[2])).href);

const inbound = new Set(["start", "chunk", "finish", "cancel"].map((kind) => "dictation_stream_" + kind));
const outbound = new Set(["ack", "finish_accepted", "partial", "final", "error"].map((kind) => "dictation_stream_" + kind));
outbound.add("status");
const seen = new Set();
const advertised = new Set();
for (const [direction, frame] of JSON.parse(readFileSync(0, "utf8"))) {
  assert.ok(direction === "inbound" || direction === "outbound", "Unknown dictation frame direction");
  const isInbound = direction === "inbound";
  const schema = isInbound ? WSInboundMessageSchema : WSOutboundMessageSchema;
  const types = isInbound ? inbound : outbound;
  const kind = frame?.message?.type;
  assert.ok(types.has(kind), "Unexpected frame in dictation capture");
  const parsed = schema.safeParse(frame);
  assert.ok(parsed.success, "Pinned codec rejected " + direction + " " + kind);
  if (kind === "status") {
    assert.equal(parsed.data.message.payload.status, "server_info");
    advertised.add(parsed.data.message.payload.capabilities?.voice?.dictation?.enabled);
  }
  seen.add(kind);
}
assert.deepEqual(seen, new Set([...inbound, ...outbound]), "Incomplete dictation frame capture");
assert.deepEqual(advertised, new Set([false, true]), "Pinned codec lost the dictation capability");
console.log("Pinned WebSocket codec accepted the dictation frames");
