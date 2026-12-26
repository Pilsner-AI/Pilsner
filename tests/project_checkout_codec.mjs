// Validate actual Rust directory frames with the two pinned upstream clients.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
const frames = JSON.parse(readFileSync(capture, "utf8"));
await withPinnedClients(deps, release, main, async (pin, { WSOutboundMessageSchema }) => {
  for (const frame of frames) {
    const message = WSOutboundMessageSchema.parse(frame).message;
    assert.equal(message.type, "fetch_agents_response");
    assert.equal(message.payload.entries.length, frame.message.payload.entries.length);
  }
  console.log(`PASS: ${pin} accepts ${frames.length} real agent directory responses`);
});
