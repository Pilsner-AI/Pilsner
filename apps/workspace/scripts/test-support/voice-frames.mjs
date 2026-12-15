import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const { WSInboundMessageSchema, WSOutboundMessageSchema } =
  await import(pathToFileURL(resolve(process.argv[2])).href);

const inbound = new Set(["set_voice_mode", "audio_played", "abort_request"]);
const outbound = new Set(["set_voice_mode_response", "audio_output"]);
const seen = new Set();
for (const [direction, frame] of JSON.parse(readFileSync(0, "utf8"))) {
  assert.ok(direction === "inbound" || direction === "outbound", "Unknown voice frame direction");
  const isInbound = direction === "inbound";
  const schema = isInbound ? WSInboundMessageSchema : WSOutboundMessageSchema;
  const types = isInbound ? inbound : outbound;
  const kind = frame?.message?.type;
  assert.ok(types.has(kind), "Unexpected frame in voice capture");
  assert.ok(schema.safeParse(frame).success, `Pinned codec rejected ${direction} ${kind}`);
  seen.add(kind);
}
assert.deepEqual(seen, new Set([...inbound, ...outbound]), "Incomplete voice frame capture");
console.log("Pinned WebSocket codec accepted the voice frames");
