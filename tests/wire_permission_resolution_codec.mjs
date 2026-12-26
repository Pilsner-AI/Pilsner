import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, capture] = process.argv.slice(2);
const frames = JSON.parse(readFileSync(capture, "utf8"));
await withPinnedClients(deps, old, current, async (label, sdk) => {
  const [legacy, owned] = frames.map(frame => sdk.WSOutboundMessageSchema.parse(frame).message.payload);
  assert.ok(legacy.agentId && legacy.event.requestId);
  assert.equal(legacy.subscriptionId, undefined);
  assert.ok(owned.subscriptionId);
  assert.equal(owned.agentId, legacy.agentId);
  assert.deepEqual(owned.event, legacy.event);
  assert.equal(owned.event.type, "permission_resolved");
  assert.equal(owned.event.provider, "claude");
  assert.deepEqual(owned.event.resolution, { behavior: "allow", selectedActionId: "allow_once" });
  // Two exported shapes are not accepted by either pinned session union.
  assert.equal(sdk.WSInboundMessageSchema.safeParse({ type: "session", message: {
    type: "send_agent_message", agentId: "fixture", text: "fixture",
  } }).success, false);
  assert.equal(sdk.WSOutboundMessageSchema.safeParse({ type: "session", message: {
    type: "agent_list", payload: { agents: [] },
  } }).success, false);
  console.log("PASS: frozen " + label + " decoded live scoped permission resolutions and rejected detached declarations");
});
