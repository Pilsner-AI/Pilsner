const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");

const { NativeEngine } = require(resolve(process.argv[2]));
const wasm = new WebAssembly.Instance(
  new WebAssembly.Module(readFileSync(process.argv[3])),
  {}
).exports;
const engine = new NativeEngine();

function pair(operation, input) {
  const json = JSON.stringify(input);
  const bytes = Buffer.from(json);
  const pointer = wasm.reserve_input(bytes.length);
  new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  const length =
    operation === "timeline" ? wasm.process_page() : wasm.process_workspace();
  assert.ok(length > 0);
  const expected = Buffer.from(
    new Uint8Array(wasm.memory.buffer, wasm.result_bytes(), length)
  ).toString();
  const actual =
    operation === "timeline"
      ? engine.processTimeline(json)
      : engine.processWorkspace(json);
  assert.equal(actual, expected);
  return JSON.parse(actual);
}

const timeline = ["The seed", " sprouted."].map((text, n) => ({
  seqStart: n + 4,
  seqEnd: n + 4,
  item: { type: "assistant_message", text },
  provider: "codex",
  sourceSeqRanges: [{ startSeq: n + 4, endSeq: n + 4 }],
  collapsed: [],
}));
const merged = pair("timeline", [timeline[0], ...timeline]);
assert.equal(merged[0].item.text, "The seed sprouted.");
assert.deepEqual(merged[0].sourceSeqRanges, [{ startSeq: 4, endSeq: 5 }]);

const sidebar = {
  kind: "sidebar",
  id: 1,
  removed: [],
  changed: [
    {
      key: "s:a",
      project: "fixture",
      status: "waiting",
      statusEntered: 1,
      created: null,
      lastPrompt: null,
      background: false,
      labels: [],
      projectRank: 0,
      displayRank: 0,
      textRank: 0,
      keyRank: 0,
      ordinal: 0,
    },
  ],
  query: {
    mode: "status",
    sort: "status",
    showBackground: false,
    projects: [],
    labels: [],
    pinned: [],
  },
};
assert.deepEqual(pair("workspace", sidebar).groups, [
  { status: "waiting", keys: [0] },
]);
assert.deepEqual(
  pair("workspace", {
    ...sidebar,
    incremental: true,
    changed: [{ ...sidebar.changed[0], status: "running" }],
  }),
  { moves: [{ ordinal: 0, from: "waiting", group: "running", before: null }] }
);
const search = {
  kind: "search",
  id: 2,
  removed: [],
  changed: [
    {
      key: 0,
      title: "catalog",
      subtitle: "payments",
      activity: 10,
      agents: ["browser login"],
    },
  ],
  tokens: ["payments", "login"],
};
assert.deepEqual(pair("workspace", search), [{ key: 0, agent: 0 }]);
assert.deepEqual(
  pair("workspace", { ...search, changed: [], removed: [0] }),
  []
);
assert.equal(pair("workspace", { kind: "release", id: 1 }), true);
assert.deepEqual(
  JSON.parse(
    new NativeEngine().processWorkspace(
      JSON.stringify({ ...sidebar, changed: [] })
    )
  ).visible,
  []
);
// The caller retains the marker only for a proven, still-open top-level fence.
const scanFence = (marker, lines) =>
  pair("workspace", { kind: "markdown_fence", marker, lines });
const openFence = scanFence(null, "```rs\nlet a = 0;\n");
assert.deepEqual(openFence, { char: "`", length: 3 });
assert.deepEqual(scanFence(openFence, "let glyph = \"\u{1F331}\";\n"), openFence);
assert.equal(scanFence(openFence, "```\n"), false);
assert.equal(scanFence(openFence, "```"), false);
assert.equal(scanFence(null, "plain text \u{1F331}\n"), false);
assert.equal(scanFence(null, "> ```rs\n> quoted code\n"), false);
assert.equal(scanFence(null, "```rs\nlet a = 0;\n```\n"), false);

function rejectWorkspace(json) {
  const bytes = Buffer.from(json);
  const pointer = wasm.reserve_input(bytes.length);
  assert.ok(pointer);
  new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
  assert.equal(wasm.process_workspace(), 0);
  assert.throws(() => engine.processWorkspace(json));
}
rejectWorkspace("{");
rejectWorkspace(
  JSON.stringify({
    ...sidebar,
    changed: [{ ...sidebar.changed[0], ordinal: 4294967295 }],
  })
);
rejectWorkspace(
  JSON.stringify({
    ...sidebar,
    changed: Array.from({ length: 20001 }, (_, i) => ({
      ...sidebar.changed[0],
      key: `s:${i}`,
    })),
  })
);
console.log(
  "Node-API and Wasm agree on timeline merges, sidebar patches, workspace search, Markdown fence boundaries, and disposal."
);
