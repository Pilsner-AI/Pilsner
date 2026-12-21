#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { stripTypeScriptTypes } from "node:module";

const [binary, migration, release] = process.argv.slice(2);
assert.ok(binary && migration && release, "usage: host_route_codec.mjs RUST_EXAMPLE PASEO_0_20_1 PASEO_0_21_3");

const pinned = [
  ["v0.20.1", migration, "ccec0727196aa4790a681349656ac01bdd51100e"],
  ["v0.21.3", release, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
];
const sourceRoot = "packages/protocol/src/";
function source(root, commit, path) {
  return execFileSync("git", ["-C", root, "show", commit + ":" + sourceRoot + path], {
    encoding: "utf8", timeout: 5000,
  });
}

const moduleUrl = code => "data:text/javascript;base64," + Buffer.from(code).toString("base64");
function load(root, commit) {
  const limit = moduleUrl(stripTypeScriptTypes(source(root, commit, "websocket-message-limit.ts")));
  const codec = stripTypeScriptTypes(source(root, commit, "binary-frames/host-route.ts"));
  const dependency = '"../websocket-message-limit.js"';
  assert.ok(codec.includes(dependency));
  return import(moduleUrl(codec.replace(dependency, JSON.stringify(limit))));
}

function oracle(vectors) {
  const result = spawnSync(binary, {
    input: vectors.map(vector => JSON.stringify(vector) + "\n").join(""),
    encoding: "utf8",
    timeout: 30_000,
  });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, result.stderr);
  const rows = result.stdout.trim().split("\n").map(line => JSON.parse(line));
  assert.equal(rows.length, vectors.length);
  return rows;
}

const view = (bytes, start, end) => Uint8Array.from(bytes).subarray(start, end);
const frame = (routeBytes, payload = []) => [
  0x30, routeBytes.length >> 8, routeBytes.length & 0xff, ...routeBytes, ...payload,
];
const malformed = [
  [],
  [0x30],
  [0x30, 0],
  [0x31, 0, 1, 0x61],
  [0x30, 0, 0, 0x61],
  [0x30, 0, 2, 0x61],
  frame(new Array(257).fill(0x61)),
  frame([0x80]),
  frame([0xc0, 0xaf]),
  frame([0xe2, 0x82]),
  frame([0xed, 0xa0, 0x80]),
  frame([0xf4, 0x90, 0x80, 0x80]),
];

const nested = frame([0x72], [0x01, 0x00, 0xff, 0x30, 0xc0]);
const payloadBytes = [0x32, 0x44, ...nested, 0x64];
const encodes = [
  { route: "route-1", payload: [] },
  { route: "r\u0000te", payload: [0, 0xff] },
  { route: "\u03bb\u6771\u{1f680}", payload: [0, 0xc0, 0xff] },
  { route: "multi", payload: payloadBytes.slice(2, -1), payloadView: [2, -1] },
  { route: "a".repeat(256), payload: [0x30] },
  { route: "\u{1f680}".repeat(64), payload: [1, 2, 3] },
  { route: "\ufeffroute\ufeff", payload: [0xff] },
  { route: "\ufeff\ufeff", payload: [0x80] },
  { route: "\ufeff", payload: [] },
  { route: "", payload: [0], rejected: true },
  { route: "a".repeat(257), payload: [], rejected: true },
  { route: "\u{1f680}".repeat(65), payload: [], rejected: true },
];

function normal(frame) {
  return frame && { route: frame.routeId, payload: [...frame.payload] };
}

function browserBoundary(codec, size) {
  const payload = new Uint8Array(size).fill(0xa5);
  let encoded = null;
  if (size <= codec.MAX_ROUTED_PAYLOAD_BYTES) {
    encoded = codec.encodeHostRouteFrame("r", payload);
    assert.deepEqual([...encoded.subarray(0, 4)], [0x30, 0, 1, 0x72]);
  } else {
    assert.throws(() => codec.encodeHostRouteFrame("r", payload), /too large/);
  }
  const raw = encoded ?? new Uint8Array(size + 4);
  if (!encoded) {
    raw.set([0x30, 0, 1, 0x72]);
    raw.set(payload, 4);
  }
  const decoded = codec.decodeHostRouteFrame(raw);
  const toBuffer = bytes => Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    encoded: encoded !== null,
    decoded: decoded && {
      route: decoded.routeId,
      same_payload: toBuffer(decoded.payload).equals(toBuffer(payload)),
    },
  };
}

for (const [label, root, commit] of pinned) {
  const codec = await load(root, commit);
  const limits = {
    opcode: codec.HOST_ROUTE_OPCODE,
    id: codec.MAX_HOST_ROUTE_ID_BYTES,
    header: codec.MAX_HOST_ROUTE_HEADER_BYTES,
    channel: codec.MAX_HOST_CHANNEL_FRAME_BYTES,
    payload: codec.MAX_ROUTED_PAYLOAD_BYTES,
  };
  const boundaries = [limits.payload, limits.payload + 1];
  const generated = encodes.map(({ route, payload, payloadView, rejected }) => {
    const bytes = payloadView ? view(payloadBytes, ...payloadView) : Uint8Array.from(payload);
    if (rejected) {
      assert.throws(() => codec.encodeHostRouteFrame(route, bytes), /Invalid host route ID/);
      return null;
    }
    return [...codec.encodeHostRouteFrame(route, bytes)];
  });

  const selected = generated.filter(bytes => bytes !== null);
  const decodes = [
    ...selected.map(bytes => ({ bytes })),
    ...selected.map(bytes => ({ bytes: [0xff, ...bytes, 0xff], view: [1, bytes.length + 1] })),
    ...malformed.map(bytes => ({ bytes })),
  ];
  const rust = oracle([
    { op: "limits" },
    ...encodes.map(({ route, payload }) => ({ op: "encode", route, payload })),
    ...decodes.map(vector => ({ op: "decode", ...vector })),
    ...boundaries.map(size => ({ op: "boundary", size })),
  ]);
  assert.deepEqual(rust.shift(), limits, label + " limits");
  for (const [index, expected] of generated.entries()) {
    const actual = rust.shift();
    assert.deepEqual(actual, expected, label + " encoded bytes " + index);
    if (actual !== null) {
      const decoded = codec.decodeHostRouteFrame(Uint8Array.from(actual));
      const route = encodes[index].route.replace(/^\ufeff/, "");
      assert.deepEqual(normal(decoded), { route, payload: encodes[index].payload });
    }
  }
  for (const { bytes, view: range } of decodes) {
    const data = range ? view(bytes, ...range) : Uint8Array.from(bytes);
    const decoded = codec.decodeHostRouteFrame(data);
    if (decoded) assert.equal(decoded.payload.buffer, data.buffer, "route payload must remain a view");
    const actual = rust.shift();
    assert.deepEqual(actual, normal(decoded), label + " decoded bytes");
    if (malformed.includes(bytes)) assert.equal(actual, null);
  }
  for (const size of boundaries) {
    assert.deepEqual(rust.shift(), browserBoundary(codec, size), label + " boundary " + size);
  }
  assert.deepEqual(rust, []);
  console.log("PASS: Paseo " + label + " host route bytes, subviews, UTF-8, malformed frames and payload limits");
}
