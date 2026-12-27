import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, old, current, capture] = process.argv.slice(2);
assert.ok(deps && old && current);
const rows = capture ? JSON.parse(readFileSync(capture, "utf8")) : null;
const envelope = message => ({ type: "session", message });

await withPinnedClients(deps, old, current, async (label, sdk) => {
  // These examples audit schema membership. They do not stand in for live frames.
  const detachedSend = sdk.SendAgentMessageSchema.parse({ type: "send_agent_message",
    agentId: "inventory-agent", text: "inventory only" });
  const detachedList = sdk.AgentListMessageSchema.parse({ type: "agent_list", payload: { agents: [] } });
  assert.equal(sdk.WSInboundMessageSchema.safeParse(envelope(detachedSend)).success, false);
  assert.equal(sdk.WSOutboundMessageSchema.safeParse(envelope(detachedList)).success, false);
  console.log(`AUDIT ${label}: detached declarations send_agent_message and agent_list fail session validation`);

  for (const schema of [sdk.ArtifactMessageSchema, sdk.AssistantChunkMessageSchema, sdk.AgentStatusMessageSchema]) {
    assert.ok(sdk.SessionOutboundMessageSchema.options.includes(schema));
  }
  console.log(`AUDIT ${label}: artifact, assistant_chunk and agent_status are members of the outbound codec`);

  for (const target of [
    { type: "agent", agentId: "inventory-agent" },
    { type: "workspace", workspaceId: "inventory-workspace" },
    { type: "screen", screenId: "inventory-screen", params: { tab: "inventory" } },
  ]) {
    const plugin = envelope({ type: "plugin.notification", payload: {
      pluginId: "inventory", notificationId: "inventory", title: "Inventory only", body: "No live emission",
      open: target, shouldNotify: false,
    } });
    assert.deepEqual(sdk.WSOutboundMessageSchema.parse(plugin).message.payload.open, target);
    assert.equal(sdk.WSOutboundMessageSchema.safeParse(envelope(target)).success, false);
  }
  console.log(`AUDIT ${label}: agent, workspace and screen are nested plugin.notification open targets`);

  if (!rows) return;
  const expected = [
    ["saved", true, "info"], ["unchanged", true, null], ["active", false, "warning"],
  ];
  assert.equal(rows.length, expected.length);
  for (const [[inbound, outbound], [id, accepted, level]] of rows.map((row, i) => [row, expected[i]])) {
    const request = sdk.WSInboundMessageSchema.parse(JSON.parse(JSON.stringify(inbound))).message;
    const reply = sdk.WSOutboundMessageSchema.parse(JSON.parse(JSON.stringify(outbound))).message;
    assert.equal(request.type, "set_agent_model_request");
    assert.equal(reply.type, "set_agent_model_response");
    assert.equal(request.requestId, id);
    assert.equal(reply.payload.requestId, request.requestId);
    assert.equal(reply.payload.agentId, request.agentId);
    assert.equal(reply.payload.accepted, accepted);
    assert.equal(reply.payload.notice?.type ?? null, level);
    if (level === "info") {
      assert.equal(reply.payload.error, null);
      assert.match(reply.payload.notice.message, /saved.*next turn/);
    }
    if (level === "warning") {
      assert.equal(reply.payload.error, reply.payload.notice.message);
      assert.match(reply.payload.notice.message, /current provider turn to end/);
    }
  }
  console.log(`PASS ${label}: both session codecs roundtrip captured Rust client requests and actual provider action replies`);
});
