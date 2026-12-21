#!/usr/bin/env node
// Read wire frames captured by workspace_waiting_journey.py.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: workspace_waiting_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const { legacy, modern } = JSON.parse(readFileSync(capture, "utf8"));
assert.ok(Array.isArray(legacy) && Array.isArray(modern), "expected legacy and modern wire captures");

const mainPin = "78ce8ef31e010c3aaa8045b946b644d2a57e6db1";
const source = execFileSync("/usr/bin/git", ["-C", resolve(main), "show",
  `${mainPin}:packages/server/src/server/workspace-waiting-status-compat.ts`,
], { encoding: "utf8", timeout: 10_000 });
const { transform } = createRequire(resolve(deps, "package.json"))("esbuild");
const { code } = await transform(source, { loader: "ts", format: "esm" });
const { workspaceStatusForClient } = await import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);

function kind(message) {
  switch (message.type) {
    case "fetch_workspace_response": return "exact";
    case "fetch_workspaces_response": return message.payload.sync ? "sync" : "page";
    case "workspace_update": return message.payload.kind === "upsert" ? "update" : null;
    default: return null;
  }
}

function rows(message) {
  if (message.type === "fetch_workspaces_response") return message.payload.entries;
  return message.payload.workspace ? [message.payload.workspace] : [];
}

const pairs = new Map();
let workspaceId;
for (const method of ["exact", "page", "sync", "update"]) {
  const select = (frames, status) => frames.find(({ message }) =>
    kind(message) === method && rows(message).some(row =>
      row.status === status && (workspaceId === undefined || row.id === workspaceId)));
  const current = select(modern, "waiting");
  assert.ok(current, `missing modern waiting ${method} frame`);
  workspaceId ??= current.message.payload.workspace.id;
  const previous = select(legacy, "running");
  assert.ok(previous, `missing legacy running ${method} frame`);
  const project = message => rows(message).find(row => row.id === workspaceId);
  const expected = workspaceStatusForClient(current.message, false);
  assert.equal(project(expected).status, "running", method);
  assert.deepEqual(project(previous.message), project(expected), `${method}: fallback altered the workspace descriptor`);
  assert.deepEqual(workspaceStatusForClient(current.message, true), current.message, method);
  pairs.set(method, { current, previous, project });
}

await withPinnedClients(deps, release, main, (label, { WSOutboundMessageSchema, WorkspaceDescriptorPayloadSchema }) => {
  for (const [method, { current, previous, project }] of pairs) {
    if (label === "0.20.1") {
      assert.equal(WorkspaceDescriptorPayloadSchema.parse(project(previous.message)).status, "running");
      assert.equal(WorkspaceDescriptorPayloadSchema.safeParse(project(current.message)).success, false);
      // This pin predates the exact read envelope, but accepts its legacy descriptor.
      if (method === "exact") continue;
      assert.equal(WSOutboundMessageSchema.safeParse(current).success, false, method);
    } else {
      assert.equal(project(WSOutboundMessageSchema.parse(current).message).status, "waiting", method);
    }
    assert.equal(project(WSOutboundMessageSchema.parse(previous).message).status, "running", method);
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} workspace waiting codec and fallback`);
});
