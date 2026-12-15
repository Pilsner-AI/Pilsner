import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const { WSInboundMessageSchema, WSOutboundMessageSchema } =
  await import(pathToFileURL(resolve(process.argv[2])).href);

const inbound = new Set(["set_voice_mode", "voice_audio_chunk", "abort_request"]);
const outbound = new Set(["status", "set_voice_mode_response", "voice_input_state", "transcription_result"]);
const seen = new Set();
const speakingStates = new Set();
const lastFlags = new Set();
for (const [direction, frame] of JSON.parse(readFileSync(0, "utf8"))) {
  assert.ok(direction === "inbound" || direction === "outbound", "Unknown live voice frame direction");
  const isInbound = direction === "inbound";
  const schema = isInbound ? WSInboundMessageSchema : WSOutboundMessageSchema;
  const types = isInbound ? inbound : outbound;
  const kind = frame?.message?.type;
  assert.ok(types.has(kind), "Unexpected frame in live voice capture");
  const parsed = schema.safeParse(frame);
  assert.ok(parsed.success, "Pinned codec rejected " + direction + " " + kind);
  if (kind === "status") {
    assert.equal(parsed.data.message.payload.status, "server_info");
    assert.equal(parsed.data.message.payload.capabilities?.voice?.voice?.enabled, true);
  } else if (kind === "voice_input_state") {
    speakingStates.add(parsed.data.message.payload.isSpeaking);
  } else if (kind === "voice_audio_chunk") {
    lastFlags.add(parsed.data.message.isLast);
  }
  seen.add(kind);
}
assert.deepEqual(seen, new Set([...inbound, ...outbound]), "Incomplete live voice frame capture");
assert.deepEqual(speakingStates, new Set([true, false]), "Pinned codec lost a speaking state");
assert.deepEqual(lastFlags, new Set([true, false]), "Pinned codec lost an end-of-utterance flag");
console.log("Pinned WebSocket codec accepted the live voice frames");
