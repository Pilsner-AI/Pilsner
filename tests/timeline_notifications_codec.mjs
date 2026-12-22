#!/usr/bin/env node
// Compare captured timeline notifications with the frozen Paseo warning and capability rules.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: timeline_notifications_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const { modern, legacy } = JSON.parse(readFileSync(capture, "utf8"));
const { transform } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function loadRules(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show", `${sha}:${name}`],
    { encoding: "utf8", timeout: 10_000 });
  const server = "packages/server/src/server";
  const session = source(`${server}/session.ts`);
  const codex = source(`${server}/agent/providers/codex-app-server-agent.ts`);
  const supports = session.match(/^  private supportsTimelineItem\([\s\S]*?^  \}/m)?.[0];
  const warning = codex.match(/^  private handleWarningNotification\([\s\S]*?^  \}/m)?.[0];
  assert.ok(supports && warning, "pinned timeline checks not found");
  const { code } = await transform([
    source("packages/protocol/src/client-capabilities.ts"), 'const CODEX_PROVIDER = "codex";',
    ...[supports, warning].map(method => `export ${method.trimStart().replace("private ", "function ")}`),
  ].join("\n"), { loader: "ts", format: "esm" });
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

await withPinnedClients(deps, release, main, async (label, { AgentTimelineCursorSchema, WSOutboundMessageSchema }) => {
  const { CLIENT_CAPS, supportsTimelineItem, handleWarningNotification } = await loadRules(label);
  const socket = {};
  const isVisible = (item, modern) => supportsTimelineItem.call({
    supports() { assert.fail("expected a socket-scoped capability check"); },
    supportsForSource(capability, source) {
      assert.equal(source, socket);
      assert.equal(capability, CLIENT_CAPS.timelineNotifications);
      return modern;
    },
  }, item, socket);

  const emitted = [];
  const codex = { shownWarningMessages: new Set(), emitEvent: event => emitted.push(event) };
  for (const message of ["Fixture warning one", "Fixture warning one", "Fixture warning two\u0007"]) {
    handleWarningNotification.call(codex, { kind: "warning", message });
  }
  assert.equal(emitted.length, 2, "Codex did not deduplicate repeated warning text");
  assert.ok(emitted.every(event => isVisible(event.item, true) && !isVisible(event.item, false)));

  function read(frame, type) {
    const message = WSOutboundMessageSchema.parse(frame).message;
    assert.equal(message.type, type);
    return message.payload;
  }

  for (const key of ["canonical", "projected", "after", "restart"]) {
    const newer = read(modern[key], "fetch_agent_timeline_response");
    const older = read(legacy[key], "fetch_agent_timeline_response");
    for (const page of [newer, older]) {
      assert.equal(page.error, null, key);
      assert.equal(page.reset, false, key);
      assert.equal(page.staleCursor, false, key);
    }
    for (const field of ["agentId", "projection", "direction", "epoch", "window", "startCursor", "endCursor"]) {
      assert.deepEqual(older[field], newer[field], `${key}.${field}`);
    }
    assert.deepEqual(older.entries, newer.entries.filter(row => isVisible(row.item, false)), key);
    const warnings = newer.entries.filter(row => row.item.type === "notification");
    if (key === "after") {
      for (const [view, page] of [[modern, newer], [legacy, older]]) {
        const cursor = AgentTimelineCursorSchema.parse(view.after_cursor);
        assert.equal(cursor.epoch, page.epoch);
        assert.ok(page.entries.every(row => row.seqStart > cursor.seq));
      }
      assert.ok(warnings.every(row => emitted.some(event => event.item.message === row.item.message)));
    } else {
      assert.deepEqual(warnings.map(({ item, provider }) => ({ type: "timeline", provider, item })), emitted, key);
    }
    assert.ok(newer.entries.some(row => row.item.type === "assistant_message"
      && row.item.text.includes("Fixture warning turn completed")), key);
  }

  const live = side => side.live.map(frame => {
    const event = read(frame, "agent_stream");
    if (event.event.type !== "timeline") return null;
    const { subscriptionId: _id, ...projection } = event;
    return projection;
  }).filter(Boolean);
  const newer = live(modern);
  assert.deepEqual(newer.filter(frame => frame.event.item.type === "notification").map(frame => frame.event), emitted);
  assert.deepEqual(live(legacy), newer.filter(frame => isVisible(frame.event.item, false)));
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} timeline notification schemas and Codex warning rules`);
});
