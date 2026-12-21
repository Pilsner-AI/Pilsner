#!/usr/bin/env node
// Read outer session envelopes captured by rewind_epoch_journey.py.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: rewind_epoch_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const { legacy, modern } = JSON.parse(readFileSync(capture, "utf8"));
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};
const { transform } = createRequire(resolve(deps, "package.json"))("esbuild");

async function loadEpochFunctions(label) {
  const [repo, sha] = pins[label];
  const source = execFileSync("/usr/bin/git", ["-C", resolve(repo), "show",
    `${sha}:packages/server/src/server/session/legacy-rewind-epoch/index.ts`,
  ], { encoding: "utf8", timeout: 10_000 });
  const { code } = await transform(source, { loader: "ts", format: "esm" });
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema, AgentTimelineCursorSchema }) => {
  const { legacyWireEpoch, readLegacyWireCursor } = await loadEpochFunctions(label);
  function payload(side, key, type) {
    const frame = side[key];
    assert.ok(frame, `missing ${key} fixture frame`);
    const message = WSOutboundMessageSchema.parse(frame).message;
    assert.equal(message.type, type, key);
    return message.payload;
  }

  const history = (side, key) => payload(side, key, "fetch_agent_timeline_response");
  const rewind = payload(modern, "transition", "agent.timeline.rewind");
  const replacement = payload(legacy, "transition", "agent.timeline.replacement");
  const agent = rewind.agentId;
  const epoch = rewind.epoch;
  const tail = history(modern, "tail");
  assert.deepEqual(tail.retirements, [{ seq: rewind.seq, retireFromSeq: rewind.retireFromSeq }]);
  assert.ok(rewind.retireFromSeq < rewind.seq);
  const retired = tail.retirements.length;
  const wireEpoch = legacyWireEpoch(epoch, retired);
  assert.notEqual(wireEpoch, epoch);
  assert.equal(replacement.agentId, agent);
  assert.equal(replacement.epoch, wireEpoch);

  for (const [key, direction] of Object.entries({
    initial: "tail", tail: "tail", stale_after: "after", valid_after: "after", valid_before: "before", restart: "tail",
  })) {
    const current = history(modern, key);
    const previous = history(legacy, key);
    const retirementCount = key === "initial" ? 0 : retired;
    for (const page of [current, previous]) {
      assert.equal(page.agentId, agent, key);
      assert.equal(page.direction, direction, key);
      assert.equal(page.projection, "projected", key);
      assert.equal(page.error, null, key);
      assert.equal(page.reset, key === "stale_after", key);
      assert.equal(page.staleCursor, key === "stale_after", key);
      assert.equal(page.gap, false, key);
    }
    assert.equal(current.epoch, epoch, key);
    assert.equal(previous.epoch, legacyWireEpoch(epoch, retirementCount), key);
    assert.ok(!Object.hasOwn(legacy[key].message.payload, "retirements"), key);
    assert.deepEqual(previous.entries, current.entries, key);
    assert.deepEqual(previous.window, current.window, key);
    for (const cursorKey of ["startCursor", "endCursor"]) {
      const cursor = previous[cursorKey];
      const expected = current[cursorKey];
      if (expected === null) {
        assert.equal(cursor, null, `${key}.${cursorKey}`);
        continue;
      }
      assert.deepEqual(readLegacyWireCursor(AgentTimelineCursorSchema.parse(cursor)),
        { epoch, seq: expected.seq, retirementCount }, `${key}.${cursorKey}`);
      assert.equal(expected.epoch, epoch, `${key}.${cursorKey}`);
    }
  }

  for (const [cursorKey, pageKey] of [["after_cursor", "valid_after"], ["before_cursor", "valid_before"]]) {
    const current = AgentTimelineCursorSchema.parse(modern[cursorKey]);
    const previous = AgentTimelineCursorSchema.parse(legacy[cursorKey]);
    assert.equal(current.epoch, epoch, cursorKey);
    assert.equal(previous.epoch, wireEpoch, cursorKey);
    assert.deepEqual(readLegacyWireCursor(previous), { ...current, retirementCount: retired }, cursorKey);
    for (const entry of history(legacy, pageKey).entries) {
      assert.ok(pageKey === "valid_after" ? entry.seqStart > previous.seq : entry.seqEnd < previous.seq,
        `${cursorKey}: page crossed its exclusive cursor`);
    }
  }
  const staleLegacy = AgentTimelineCursorSchema.parse(legacy.stale_cursor);
  assert.deepEqual(readLegacyWireCursor(staleLegacy), { epoch, seq: staleLegacy.seq, retirementCount: 0 });
  const staleModern = AgentTimelineCursorSchema.parse(modern.stale_cursor);
  assert.equal(staleModern.epoch, wireEpoch);
  assert.deepEqual(readLegacyWireCursor(staleModern), { epoch, seq: staleModern.seq, retirementCount: retired });

  const current = payload(modern, "follow", "agent_stream");
  const previous = payload(legacy, "follow", "agent_stream");
  assert.equal(current.agentId, agent);
  assert.equal(current.event.type, "timeline");
  assert.equal(current.epoch, epoch);
  assert.deepEqual(readLegacyWireCursor({ epoch: previous.epoch, seq: previous.seq }),
    { epoch, seq: current.seq, retirementCount: retired });
  assert.deepEqual(previous.event, current.event);
  assert.equal(previous.agentId, agent);

  const active = tail.entries;
  const promptRows = active.filter(row => row.item.type === "user_message");
  assert.ok(promptRows.length > 0);
  const retiredMessages = history(modern, "initial").entries.filter(row =>
    row.seqStart >= rewind.retireFromSeq && row.item.type === "user_message");
  assert.ok(retiredMessages.length > 0);
  for (const [key, type] of [
    ["search", "agent.timeline.search.response"],
    ["search_retired", "agent.timeline.search.response"],
    ["list_prompts", "agent.timeline.list_prompts.response"],
  ]) {
    const current = payload(modern, key, type);
    const previous = payload(legacy, key, type);
    for (const [result, expectedEpoch] of [[current, epoch], [previous, wireEpoch]]) {
      assert.equal(result.agentId, agent, key);
      assert.equal(result.epoch, expectedEpoch, key);
      assert.equal(result.error, null, key);
    }
    if (key === "list_prompts") {
      assert.deepEqual(previous.prompts, current.prompts);
      assert.deepEqual(current.prompts.map(({ seq, preview }) => [seq, preview]),
        promptRows.map(row => [row.seqStart, row.item.text]));
    } else {
      assert.deepEqual(previous.locations, current.locations, key);
      assert.equal(previous.nextCursor, current.nextCursor, key);
      if (key === "search_retired") {
        assert.deepEqual(current.locations, []);
        assert.equal(current.nextCursor, null);
      } else {
        assert.ok(current.locations.length > 0, "missing retained search hit");
        for (const { seq, role } of current.locations) {
          assert.ok(active.some(row => row.seqStart <= seq && seq <= row.seqEnd
            && row.item.type === (role === "user" ? "user_message" : "assistant_message")),
          "search hit falls outside active projected history");
        }
      }
    }
  }

  const forkType = "agent.fork_context.response";
  const fork = payload(modern, "fork_context", forkType);
  const legacyFork = payload(legacy, "fork_context", forkType);
  const forkCursor = AgentTimelineCursorSchema.parse(modern.fork_cursor);
  const legacyForkCursor = AgentTimelineCursorSchema.parse(legacy.fork_cursor);
  assert.equal(forkCursor.epoch, epoch);
  assert.deepEqual(readLegacyWireCursor(legacyForkCursor), { ...forkCursor, retirementCount: retired });
  assert.deepEqual(fork.boundaryCursor, forkCursor);
  assert.deepEqual(legacyFork.boundaryCursor, legacyForkCursor);
  const boundary = active.find(row => row.seqEnd === forkCursor.seq && row.item.type === "assistant_message");
  assert.ok(boundary, "fork cursor must select a retained assistant response");
  for (const response of [fork, legacyFork]) {
    assert.equal(response.agentId, agent);
    assert.equal(response.error, null);
    assert.equal(response.boundaryMessageId, null);
    assert.ok(response.itemCount > 0);
    assert.ok(response.attachment.text.includes(boundary.item.text));
    for (const row of retiredMessages) assert.ok(!response.attachment.text.includes(row.item.text));
  }
  assert.equal(legacyFork.itemCount, fork.itemCount);
  assert.deepEqual(legacyFork.attachment, fork.attachment);

  for (const [side, otherEpoch] of [[modern, wireEpoch], [legacy, epoch]]) {
    const staleCursor = AgentTimelineCursorSchema.parse(side.fork_stale_cursor);
    assert.deepEqual(staleCursor, { ...forkCursor, epoch: otherEpoch });
    const stale = payload(side, "fork_stale", forkType);
    assert.deepEqual(stale.boundaryCursor, staleCursor);
    const withdrawn = payload(side, "fork_retired", forkType);
    assert.ok(retiredMessages.some(row => row.item.messageId === withdrawn.boundaryMessageId));
    for (const response of [stale, withdrawn]) {
      assert.equal(response.agentId, agent);
      assert.equal(typeof response.error, "string");
      assert.ok(response.error.length > 0);
      assert.equal(response.attachment, null);
      assert.equal(response.itemCount, 0);
    }
  }

  const subscribeType = "agent.timeline.set_subscription.response";
  for (const [side, viewEpoch, otherEpoch] of [[modern, epoch, wireEpoch], [legacy, wireEpoch, epoch]]) {
    if (!Object.hasOwn(side, "subscribe_fresh")) continue;
    const cursor = AgentTimelineCursorSchema.parse(side.subscribe_cursor);
    const page = history(side, "subscription_tail");
    assert.equal(cursor.epoch, viewEpoch);
    assert.deepEqual(cursor, page.endCursor);
    assert.ok(cursor.seq > rewind.seq, "subscription cursor must follow the retirement");
    assert.deepEqual(AgentTimelineCursorSchema.parse(side.subscribe_stale_cursor), { ...cursor, epoch: otherEpoch });
    const fresh = payload(side, "subscribe_fresh", subscribeType);
    const stale = payload(side, "subscribe_stale", subscribeType);
    for (const response of [fresh, stale]) assert.deepEqual(response.agentIds, [agent]);
    assert.equal(fresh.timelines[agent], "current");
    assert.equal(fresh.agents[agent].id, agent);
    assert.equal(stale.timelines[agent], "behind");
    assert.equal(stale.agents?.[agent], undefined);
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} rewind epochs, cursors and projected history`);
});
