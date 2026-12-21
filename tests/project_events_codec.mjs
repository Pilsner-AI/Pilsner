#!/usr/bin/env node
// Validate the raw frames captured by project_events_journey.py.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: project_events_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const views = JSON.parse(readFileSync(capture, "utf8"));
const { build } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function pinnedDelivery(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show", `${sha}:${name}`],
    { encoding: "utf8", timeout: 10_000 });
  const session = source("packages/server/src/server/session.ts");
  // Load the pin's function verbatim without booting its unrelated subsystems.
  const policy = session.match(/^function legacyWantsEvent\([\s\S]+?^\}/m)?.[0];
  assert.ok(policy, "pinned implicit event policy not found");
  const capabilities = source("packages/protocol/src/client-capabilities.ts");
  const directory = "packages/server/src/server/session/owned-subscriptions/";
  const bundle = await build({
    stdin: {
      contents: [capabilities, `export ${policy}`, source(`${directory}index.ts`)].join("\n"),
      loader: "ts",
    },
    bundle: true, write: false, platform: "node", format: "esm",
    plugins: [{ name: "pinned-replies", setup(builder) {
      builder.onResolve({ filter: /^\.\/replies\.js$/ }, () => ({ path: "replies", namespace: "pin" }));
      builder.onLoad({ filter: /^replies$/, namespace: "pin" }, () => ({ contents: source(`${directory}replies.ts`), loader: "ts" }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString("base64")}`);
}

const project = "project.update";
const subscribe = "session.events.set_subscription";
const releaseKind = "subscription.release";

await withPinnedClients(deps, release, main, async (label, { WSInboundMessageSchema, WSOutboundMessageSchema }) => {
  const { CLIENT_CAPS, SessionDelivery, legacyWantsEvent } = await pinnedDelivery(label);
  const p = CLIENT_CAPS.projectUpdates;
  const e = CLIENT_CAPS.explicitEventSubscriptions;
  const o = CLIENT_CAPS.ownedSubscriptions;
  assert.equal(legacyWantsEvent(project, new Set()), false);
  assert.equal(legacyWantsEvent(project, new Set([p])), true);
  assert.equal(legacyWantsEvent(project, new Set([p, e])), false);

  const baseline = new Map();
  for (const [name, owned, fallback] of [
    ["implicit", false, true], ["explicit_legacy", false, false], ["owned", true, false],
    ["combined_legacy", false, true], ["direct_legacy", false, false],
  ]) {
    const { requests, replies, events } = views[name];
    const hello = WSInboundMessageSchema.parse(requests.hello);
    assert.equal(hello.type, "hello");
    const caps = new Set(Object.keys(hello.capabilities).filter(key => hello.capabilities[key] === true));
    assert.equal(caps.has(o), owned, name);
    assert.equal(legacyWantsEvent(project, caps) && !owned, fallback, name);
    const request = requests.subscribe && WSInboundMessageSchema.parse(requests.subscribe).message;
    assert.equal(Boolean(request), name !== "implicit", name);
    const frames = ["upsert", "remove"].map(kind => {
      const frame = events[kind];
      const message = WSOutboundMessageSchema.parse(frame).message;
      assert.equal(message.type, project);
      assert.equal(message.payload.kind, kind);
      assert.equal(Object.hasOwn(frame.message.payload, "subscriptionId"), owned, `${name}.${kind}`);
      const { subscriptionId: _id, ...projection } = message.payload;
      if (baseline.has(kind)) assert.deepEqual(projection, baseline.get(kind), `${name}.${kind}`);
      else baseline.set(kind, projection);
      return message;
    });
    if (!request) continue;
    assert.equal(request.type, `${subscribe}.request`);
    assert.ok(request.events.includes(project), name);
    const reply = WSOutboundMessageSchema.parse(replies.subscribe).message;
    assert.equal(reply.type, `${subscribe}.response`);
    assert.equal(reply.payload.requestId, request.requestId);
    const id = reply.payload.subscriptionId;
    assert.ok(id, name);
    if (owned) for (const frame of frames) assert.equal(frame.payload.subscriptionId, id);

    const emitted = [];
    const socket = {};
    const delivery = new SessionDelivery((_socket, message) => emitted.push(message));
    delivery.attach(socket, owned);
    await delivery.request(socket, request, async () => {
      const owner = delivery.begin("events", undefined, () => {});
      const ack = { ...reply, payload: { ...reply.payload, subscriptionId: owner.responseId } };
      assert.equal(delivery.authorizeReply(ack, socket).payload.subscriptionId, owner.responseId);
      for (const frame of frames) {
        const { subscriptionId: _id, ...payload } = frame.payload;
        owner.emit({ ...frame, payload });
      }
      assert.deepEqual(emitted.map(frame => frame.payload.subscriptionId),
        frames.map(() => owned ? owner.responseId : undefined));
    });
    await delivery.close();
    if (requests.release) {
      const release = WSInboundMessageSchema.parse(requests.release).message;
      const result = WSOutboundMessageSchema.parse(replies.release).message;
      assert.equal(release.type, `${releaseKind}.request`);
      assert.equal(result.type, `${releaseKind}.response`);
      assert.equal(result.payload.requestId, release.requestId);
      assert.equal(result.payload.subscriptionId, id);
      assert.equal(release.subscriptionId, id);
    }
  }
  assert.equal(baseline.get("upsert").project.projectId, baseline.get("remove").projectId);
  if (views.silent) assert.deepEqual(views.silent.events, {});
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} project events and ownership matrix`);
});
