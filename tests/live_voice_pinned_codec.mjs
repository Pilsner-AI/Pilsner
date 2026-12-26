import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, older, current, capture] = process.argv.slice(2);
const frames = JSON.parse(readFileSync(capture, "utf8"));
await withPinnedClients(deps, older, current, async (label, { WSInboundMessageSchema, WSOutboundMessageSchema }) => {
  const seen = new Set();
  const speaking = new Set();
  const last = new Set();
  const modes = new Set();
  for (const [direction, frame] of frames) {
    const kind = frame.message.type;
    const schema = direction === "inbound" ? WSInboundMessageSchema : WSOutboundMessageSchema;
    const parsed = schema.safeParse(frame);
    assert.ok(parsed.success, label + ": " + direction + " " + kind);
    const message = parsed.data.message;
    seen.add(kind);
    if (kind === "status") {
      assert.equal(message.payload.status, "server_info");
      assert.equal(message.payload.capabilities.voice.voice.enabled, true);
      assert.equal(message.payload.capabilities.voice.dictation.enabled, true);
    }
    if (kind === "voice_input_state") speaking.add(message.payload.isSpeaking);
    if (kind === "voice_audio_chunk") last.add(message.isLast);
    if (kind === "set_voice_mode") modes.add(message.enabled);
  }
  assert.deepEqual(seen, new Set(["status", "set_voice_mode", "set_voice_mode_response",
    "voice_audio_chunk", "voice_input_state", "transcription_result", "abort_request"]));
  for (const values of [speaking, last, modes]) assert.deepEqual(values, new Set([true, false]));
  console.log("PASS: frozen " + label + " live voice discriminators, admission flags and utterance boundaries");
});
