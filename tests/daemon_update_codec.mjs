import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, frames] = process.argv.slice(2);
const capture = JSON.parse(readFileSync(frames));
await withPinnedClients(deps, release, main, async (label, sdk) => {
  const requests = new Map();
  for (const [direction, raw] of capture) {
    const schema = direction === "inbound" ? sdk.WSInboundMessageSchema : sdk.WSOutboundMessageSchema;
    const { type, message } = schema.parse(raw);
    assert.equal(type, "session");
    if (direction === "inbound") {
      assert.equal(message.type, "daemon.update.request");
      requests.set(message.requestId, { phases: [] });
    } else {
      const { requestId, phase } = message.payload;
      const request = requests.get(requestId);
      assert.ok(request);
      assert.equal(request.result, undefined);
      if (message.type === "daemon.update.progress") request.phases.push(phase);
      else {
        assert.equal(message.type, "daemon.update.response");
        request.result = message.payload;
      }
    }
  }
  const [failure, success] = [...requests.values()];
  assert.equal(requests.size, 2);
  assert.deepEqual(failure.phases, ["starting", "downloading"]);
  assert.equal(failure.result.success, false);
  assert.deepEqual(success.phases, ["starting", "downloading", "installing", "complete"]);
  assert.equal(success.result.success, true);
  assert.notEqual(success.result.previousVersion, success.result.newVersion);
  console.log("PASS: " + label + " pinned codec validated captured daemon update requests, progress, and results");
});
