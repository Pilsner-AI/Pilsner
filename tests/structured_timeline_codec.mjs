import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
const providers = JSON.parse(readFileSync(capture));
await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema }) => {
  for (const [provider, view] of Object.entries(providers)) {
    function decode(frame, type) {
      const envelope = WSOutboundMessageSchema.parse(frame);
      assert.equal(envelope.type, "session");
      assert.equal(envelope.message.type, type);
      return envelope.message.payload;
    }
    const events = view.live.map(frame => decode(frame, "agent_stream"));
    assert.ok(events.length > 0);
    assert.ok(events.every((event, i) => event.agentId === view.agent &&
      event.epoch === events[0].epoch && (!i || event.seq > events[i - 1].seq)));
    const live = events.map(event => event.event.item).filter(Boolean);
    const canonical = decode(view.canonical, "fetch_agent_timeline_response");
    const projected = decode(view.projected, "fetch_agent_timeline_response");
    if (label === "main") {
      const metrics = events.find(({ event }) => event.type === "turn_completed")?.event.metrics;
      assert.equal(metrics?.[0].label, "Model");
      for (const page of [canonical, projected]) {
        assert.deepEqual(page.entries.flatMap(entry => entry.turnMetrics ?? []), metrics);
      }
    }
    const structured = items => items.filter(item => item.type === "tool_call" || item.type === "todo");
    const tools = structured(live);
    assert.deepEqual(structured(canonical.entries.map(entry => entry.item)), tools);
    assert.ok(projected.entries.some(entry => entry.item.type === "tool_call"));
    const statuses = view.status.map(frame => decode(frame, "agent_update"))
      .filter(update => update.kind === "upsert").map(update => update.agent);
    assert.ok(statuses.every(status => status.id === view.agent));
    assert.ok(statuses.some(status => status.status === "running"));
    assert.ok(statuses.some(status => status.status === "idle"));
    const shapes = new Map();
    for (const item of tools) {
      if (item.type === "tool_call") {
        const group = shapes.get(item.detail.type) ?? [];
        group.push(item);
        shapes.set(item.detail.type, group);
      }
    }
    if (provider === "codex") {
      const compactions = items => items.filter(item => item.type === "compaction").map(item => item.status);
      assert.deepEqual(compactions(live), ["loading", "completed", "loading", "completed"]);
      assert.deepEqual(compactions(canonical.entries.map(entry => entry.item)), compactions(live));
      assert.equal(events.at(-2).event.item?.status, "completed");
      assert.deepEqual([...shapes.keys()], ["shell", "edit", "write", "search", "unknown", "plan", "sub_agent"]);
      assert.deepEqual(shapes.get("shell").map(item => item.status), ["running", "failed"]);
      assert.deepEqual(shapes.get("search").map(item => item.status), ["running", "canceled"]);
      assert.equal(shapes.get("plan")[0].detail.text, "## Fixture plan");
      assert.deepEqual(tools.find(item => item.type === "todo").items.map(item => [item.status, item.completed]),
        [["completed", true], ["in_progress", false], ["pending", false]]);
    } else if (provider === "mock") {
      assert.deepEqual([...shapes.keys()], ["read", "search", "edit", "shell"]);
      assert.match(shapes.get("read")[1].detail.content, /export function ConversationList/);
    } else {
      assert.equal(provider, "structured-acp");
      assert.deepEqual([...shapes.keys()], ["read", "fetch", "plain_text"]);
      assert.deepEqual(shapes.get("read").map(item => [item.status, item.detail.filePath]),
        [["running", "source.txt"], ["completed", "source.txt"]]);
      assert.deepEqual(shapes.get("fetch").map(item => [item.status, item.detail.url]),
        [["running", "https://example.invalid/reference"], ["failed", "https://example.invalid/reference"]]);
      assert.deepEqual(shapes.get("plain_text").map(item => [item.status, item.detail]),
        [["completed", { type: "plain_text" }]]);
      assert.equal(tools.find(item => item.type === "todo").items[0].status, "in_progress");
    }
    for (const group of shapes.values()) {
      assert.ok(group.every(item => item.callId === group[0].callId));
      assert.ok(group.every(item => item.status === "failed" ? item.error !== null : item.error === null));
    }
    console.log("PASS: frozen " + label + " decoded real " + provider + " structured, history, and live status frames");
  }
});
