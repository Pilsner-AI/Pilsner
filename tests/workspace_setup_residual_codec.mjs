import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, capture] = process.argv.slice(2);
const frames = JSON.parse(readFileSync(capture, "utf8"));
await withPinnedClients(deps, old, current, async (label, sdk) => {
  const statuses = ["blocked", "running", "failed"];
  assert.equal(frames.length, 2 * statuses.length);
  for (const [index, status] of statuses.entries()) {
    const [[inbound, request], [outbound, response]] = frames.slice(2 * index, 2 * index + 2);
    assert.equal(inbound, "inbound");
    assert.equal(outbound, "outbound");
    const sent = sdk.WSInboundMessageSchema.parse(request).message;
    const reply = sdk.WSOutboundMessageSchema.parse(response).message;
    assert.equal(sent.type, "workspace_setup_status_request");
    assert.equal(reply.type, "workspace_setup_status_response");
    assert.equal(reply.payload.requestId, sent.requestId);
    assert.equal(reply.payload.workspaceId, sent.workspaceId);
    assert.equal(reply.payload.snapshot.status, status);
    assert.equal(reply.payload.snapshot.detail.type, "worktree_setup");
  }
  console.log("PASS: frozen " + label + " decoded worktree setup before, during, and after interrupted execution");
});
