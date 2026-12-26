import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [dependencies, migration, release, capture] = process.argv.slice(2);
assert.ok(dependencies && migration && release && capture);
const frames = JSON.parse(readFileSync(capture, "utf8"));

await withPinnedClients(dependencies, migration, release, async (pin, sdk) => {
  const inbound = message => sdk.WSInboundMessageSchema.parse({ type: "session", message }).message;
  const outbound = message => sdk.WSOutboundMessageSchema.parse({ type: "session", message }).message;
  const open = inbound({
    type: "hosts.link.open.request", requestId: frames.opened.payload.requestId,
    channelId: "fixture", flowControl: true,
  });
  const accepted = outbound(frames.opened);
  assert.equal(accepted.type, "hosts.link.open.response");
  assert.equal(accepted.payload.requestId, open.requestId);
  assert.equal(accepted.payload.flowControl, undefined);
  const routeId = accepted.payload.routeId;
  assert.equal(inbound({ type: "hosts.link.ack.request", routeId, sequence: 1 }).routeId, routeId);
  for (const [key, kind] of [
    ["ready", "status"], ["read", "fetch_workspaces_response"], ["nested", "rpc_error"],
  ]) {
    const frame = outbound(frames[key]);
    assert.equal(frame.type, "hosts.route.frame");
    assert.equal(frame.payload.subscriptionId, routeId);
    assert.equal(sdk.WSOutboundMessageSchema.parse(JSON.parse(frame.payload.data)).message.type, kind);
  }
  assert.equal(outbound(frames.revoked).payload.code, "permission_denied");
  for (const denial of frames.browserErrors) {
    const query = inbound({
      type: "browser.host.register.request", requestId: denial.payload.requestId,
      hostKind: "desktop", supportedCommands: ["list_tabs"],
    });
    const reply = outbound(denial);
    assert.equal(reply.type, "rpc_error");
    assert.equal(reply.payload.requestType, query.type);
    assert.equal(reply.payload.requestId, query.requestId);
    assert.equal(reply.payload.subscriptionId, undefined);
  }
  console.log(`PASS: ${pin} decoded host link session and browser registration denials`);
});
