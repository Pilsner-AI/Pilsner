import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [dependencies, migration, release, capture] = process.argv.slice(2);
assert.ok(dependencies && migration && release && capture);
const frames = JSON.parse(readFileSync(capture, "utf8"));

await withPinnedClients(dependencies, migration, release, async (label, sdk) => {
  const inbound = message => sdk.WSInboundMessageSchema.parse({ type: "session", message }).message;
  const registered = sdk.WSOutboundMessageSchema.parse(frames.accepted).message;
  const command = sdk.WSOutboundMessageSchema.parse(frames.execute).message;
  assert.equal(registered.payload.requestId, inbound(frames.register).requestId);
  assert.equal(command.subscriptionId, registered.payload.subscriptionId);
  assert.equal(command.command.command, "list_tabs");
  assert.equal(inbound(frames.result).payload.requestId, command.requestId);
  console.log(`PASS: ${label} decoded browser registration and tab inventory round trip`);
});
