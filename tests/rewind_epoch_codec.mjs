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
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} rewind epochs, cursors and projected history`);
});
