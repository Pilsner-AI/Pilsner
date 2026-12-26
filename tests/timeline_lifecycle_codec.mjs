import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture);
const views = JSON.parse(readFileSync(capture, "utf8"));
const expected = { completed: "turn_completed", failed: "turn_failed", interrupted: "turn_canceled" };

await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema }) => {
  for (const [viewName, view] of Object.entries(views)) {
    function read(frame, kind) {
      const message = WSOutboundMessageSchema.parse(frame).message;
      assert.equal(message.type, kind);
      return message.payload;
    }
    function stream(frames) {
      const messages = frames.map(frame => read(frame, "agent_stream"));
      assert.ok(messages.length >= 2);
      let previousSeq = 0;
      for (const event of messages) {
        assert.equal(event.agentId, messages[0].agentId);
        assert.equal(event.subscriptionId, messages[0].subscriptionId);
        if (event.seq !== undefined) {
          assert.equal(event.epoch, messages[0].epoch);
          assert.ok(event.seq > previousSeq);
          previousSeq = event.seq;
        }
      }
      assert.ok(previousSeq > 0);
      return messages.map(message => message.event);
    }
    for (const [status, type] of Object.entries(expected)) {
      const events = stream(view[status]);
      assert.equal(events.at(-1).type, type);
      assert.equal(events.at(-1).provider, "codex");
      assert.ok(events.some(event => event.type === "thread_started"));
      const starts = events.filter(event => event.type === "turn_started");
      assert.equal(starts.length, 1);
      assert.equal(starts[0].provider, "codex");
      const raw = view[status].map(frame => frame.message.payload.event);
      const turn = raw.find(event => event.type === "turn_started").turnId;
      assert.ok(typeof turn === "string" && turn.length > 0);
      assert.equal(raw.at(-1).turnId, turn);
      assert.equal(raw.find(event => event.item?.type === "user_message").turnId, turn);
      if (status === "completed") {
        assert.ok(events.some(event => event.type === "timeline"
          && event.item.type === "assistant_message" && event.item.text === "Synthetic assistant reply"));
      } else if (status === "failed") {
        assert.equal(events.at(-1).error, "Synthetic provider failure");
      } else {
        assert.equal(events.at(-1).reason, "stopped");
      }
    }
    const tools = stream(view.tools).filter(event => event.type === "timeline")
      .map(event => event.item).filter(item => item.type === "tool_call");
    assert.deepEqual(tools.map(item => item.status), ["running", "completed"]);
    assert.ok(tools.every(item => item.name === "Hoplite workspace" && item.error === null));
    assert.equal(tools[0].callId, tools[1].callId);
    const page = read(view.tools_page, "fetch_agent_timeline_response");
    assert.equal(page.error, null);
    const reloaded = page.entries.map(row => row.item).filter(item => item.type === "tool_call");
    assert.deepEqual(reloaded.map(item => [item.callId, item.status]), tools.map(item => [item.callId, item.status]));
    console.log("PASS: frozen " + label + ", " + viewName + " captured lifecycle and tool frames");
  }
});
