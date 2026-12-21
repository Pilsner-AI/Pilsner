#!/usr/bin/env node
// Validate captured history against the two immutable Paseo projections.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: reasoning_projection_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const views = JSON.parse(readFileSync(capture, "utf8"));
const { build } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function pinnedProjection(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show", `${sha}:${name}`],
    { encoding: "utf8", timeout: 10_000 });
  const server = "packages/server/src/server";
  const filter = source(`${server}/session.ts`).match(/collapsed: (\([\s\S]*?entry\.collapsed\.filter\(\(value\) => value !== "reasoning_merge"\))/)?.[1];
  assert.ok(filter, "pinned reasoning capability filter not found");
  const inputs = new Map([
    ["./assistant-message.js", `${server}/agent/assistant-message.ts`],
    ["@getpaseo/protocol/timeline-turn", "packages/protocol/src/timeline-turn.ts"],
    ["@getpaseo/protocol/timeline-identity", "packages/protocol/src/timeline-identity.ts"],
  ]);
  const bundle = await build({
    stdin: {
      contents: [source(`${server}/agent/timeline-projection.ts`),
        source("packages/protocol/src/client-capabilities.ts"),
        `export function collapseForSocket(entry, source, capabilityReader) { return (function () { return ${filter}; }).call(capabilityReader); }`,
      ].join("\n"),
      loader: "ts",
    },
    bundle: true, write: false, platform: "node", format: "esm",
    plugins: [{ name: "pinned-projection-dependencies", setup(builder) {
      builder.onResolve({ filter: /^(@getpaseo\/protocol\/timeline-(?:turn|identity)|\.\/assistant-message\.js)$/ },
        ({ path }) => ({ path: inputs.get(path), namespace: "pin" }));
      builder.onLoad({ filter: /.*/, namespace: "pin" }, ({ path }) => ({ contents: source(path), loader: "ts" }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString("base64")}`);
}

await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema }) => {
  const { projectTimelineRows, collapseForSocket, CLIENT_CAPS } = await pinnedProjection(label);
  const socket = {};
  const page = (side, key) => {
    const message = WSOutboundMessageSchema.parse(side[key]).message;
    assert.equal(message.type, "fetch_agent_timeline_response", key);
    assert.equal(message.payload.error, null, key);
    assert.equal(message.payload.reset, false, key);
    return message.payload;
  };
  const canonical = page(views.modern, "canonical");
  assert.equal(canonical.projection, "canonical");
  assert.deepEqual(page(views.legacy, "canonical").entries, canonical.entries);
  assert.ok(canonical.entries.filter(row => row.item.type === "reasoning").length > 1);
  for (const row of canonical.entries) {
    assert.equal(row.seqStart, row.seqEnd);
    assert.deepEqual(row.sourceSeqRanges, [{ startSeq: row.seqStart, endSeq: row.seqStart }]);
    assert.deepEqual(row.collapsed, []);
    assert.ok(Number.isFinite(Date.parse(row.timestamp)));
  }

  for (const [name, modern] of [["modern", true], ["legacy", false]]) {
    const view = views[name];
    const reader = {
      supports() { assert.fail("expected socket-scoped support check"); },
      supportsForSource(capability, source) {
        assert.equal(capability, CLIENT_CAPS.reasoningMergeEnum);
        assert.equal(source, socket);
        return modern;
      },
    };
    for (const key of ["projected", "after", "before", "spoof"]) {
      const current = page(view, key);
      assert.equal(current.projection, "projected", key);
      assert.equal(current.direction, ["after", "before"].includes(key) ? key : "tail", key);
      assert.ok(current.startCursor && current.endCursor, `${name}.${key} must contain a page`);
      const rows = canonical.entries.filter(row => current.startCursor.seq <= row.seqStart
        && row.seqEnd <= current.endCursor.seq);
      if (["projected", "spoof"].includes(key)) assert.deepEqual(rows, canonical.entries, key);
      if (view[`${key}_cursor`]) {
        const cursor = view[`${key}_cursor`];
        assert.equal(cursor.epoch, current.epoch, key);
        assert.ok(rows.every(row => key === "after" ? row.seqStart > cursor.seq : row.seqEnd < cursor.seq), key);
      }
      const expected = projectTimelineRows({ rows, mode: "projected" });
      if (key === "projected") assert.ok(expected.some(row => row.collapsed.includes("reasoning_merge")));
      const projected = expected.map(row => ({ ...row, collapsed: collapseForSocket(row, socket, reader) }));
      assert.deepEqual(current.entries, projected, `${name}.${key}`);
    }
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} reasoning projection and socket capability filter`);
});
