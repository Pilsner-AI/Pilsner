#!/usr/bin/env node
// Validate the raw envelopes captured by event_subscription_journey.py.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: event_subscription_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const { modern, legacy } = JSON.parse(readFileSync(capture, "utf8"));
const { build, transform } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};
const subscribe = "session.events.set_subscription";
const unsubscribe = "subscription.release";
const catalog = "providers_snapshot_update";
const config = "status.daemon_config_changed";

async function pinnedDelivery(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show",
    `${sha}:packages/server/src/server/session/owned-subscriptions/${name}.ts`,
  ], { encoding: "utf8", timeout: 10_000 });
  const bundle = await build({
    stdin: { contents: source("index"), loader: "ts" },
    bundle: true, write: false, platform: "node", format: "esm",
    plugins: [{ name: "pinned-replies", setup(builder) {
      builder.onResolve({ filter: /^\.\/replies\.js$/ }, () => ({ path: "replies", namespace: "pin" }));
      builder.onLoad({ filter: /^replies$/, namespace: "pin" }, () => ({ contents: source("replies"), loader: "ts" }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].contents).toString("base64")}`);
}

async function pinnedNormalizer(label) {
  const [repo, sha] = pins[label];
  const source = execFileSync("/usr/bin/git", ["-C", resolve(repo), "show",
    `${sha}:packages/protocol/src/validation/unknown-variants.ts`,
  ], { encoding: "utf8", timeout: 10_000 });
  const { code } = await transform(source, { loader: "ts", format: "esm" });
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

await withPinnedClients(deps, release, main, async (label, {
  SessionEventSubscriptionSchema, WSInboundMessageSchema, WSOutboundMessageSchema,
}) => {
  const { SessionDelivery } = await pinnedDelivery(label);
  const { safeParseSkippingUnknownVariants } = await pinnedNormalizer(label);
  for (const [side, owned] of [[legacy, false], [modern, true]]) {
    const inbound = key => {
      const raw = side.requests[key];
      const normalized = safeParseSkippingUnknownVariants(WSInboundMessageSchema, raw);
      assert.ok(normalized.success, key);
      return normalized.data.message;
    };
    const outbound = key => WSOutboundMessageSchema.parse(side.replies[key]).message;
    const checkReply = (key, kind) => {
      const request = inbound(key);
      const reply = outbound(key);
      assert.equal(request.type, `${kind}.request`, key);
      assert.equal(reply.type, `${kind}.response`, key);
      assert.equal(reply.payload.requestId, request.requestId, key);
      return reply.payload.subscriptionId;
    };

    const accepted = checkReply("accepted", subscribe);
    assert.ok(accepted);
    assert.ok(inbound("accepted").events.includes(catalog));
    const update = WSOutboundMessageSchema.parse(side.events.catalog_update).message;
    assert.equal(update.type, catalog);
    assert.equal(Object.hasOwn(side.events.catalog_update.message.payload, "subscriptionId"), owned);
    if (owned) assert.equal(update.payload.subscriptionId, accepted);

    const deliveryUpdates = [];
    const delivery = new SessionDelivery((_socket, message) => deliveryUpdates.push(message));
    const socket = {};
    delivery.attach(socket, owned);
    const request = inbound("accepted");
    await delivery.request(socket, request, async () => {
      const owner = delivery.begin("events", undefined, () => {});
      const ack = { type: `${subscribe}.response`, payload: { requestId: request.requestId, subscriptionId: owner.responseId } };
      // The socket path uses authorizeReply via emitForSource. Generic reply
      // strips some legacy fields but does not represent that path.
      assert.equal(delivery.authorizeReply(ack, socket).payload.subscriptionId, owner.responseId);
      assert.ok(owner.responseId);
      const { subscriptionId: _id, ...payload } = update.payload;
      owner.emit({ type: catalog, payload });
      assert.equal(Object.hasOwn(deliveryUpdates[0].payload, "subscriptionId"), owned);
      if (owned) assert.equal(deliveryUpdates[0].payload.subscriptionId, owner.responseId);
    });
    await delivery.close();

    for (const key of ["filtered_non_string", "filtered_unknown"]) {
      const raw = side.requests[key];
      assert.equal(WSInboundMessageSchema.safeParse(raw).success, false, key);
      const normalized = safeParseSkippingUnknownVariants(WSInboundMessageSchema, raw);
      assert.ok(normalized.success, key);
      const invalid = raw.message.events.flatMap((event, index) =>
        SessionEventSubscriptionSchema.safeParse(event).success ? [] : [["message", "events", index]]);
      assert.ok(invalid.length > 0, key);
      assert.deepEqual(normalized.skipped, invalid, key);
      const id = checkReply(key, subscribe);
      assert.ok(id && id !== accepted, key);
      const frame = side.events[`${key}_update`];
      const event = WSOutboundMessageSchema.parse(frame).message;
      const name = event.type === "status" ? `status.${event.payload.status}` : event.type;
      assert.deepEqual(normalized.data.message.events, [name], key);
      assert.equal(Object.hasOwn(frame.message.payload, "subscriptionId"), owned, key);
      if (owned) assert.equal(frame.message.payload.subscriptionId, id, key);
    }

    if (owned) {
      const duplicates = checkReply("duplicates", subscribe);
      const events = inbound("duplicates").events;
      assert.ok(duplicates && duplicates !== accepted);
      assert.ok(events.length > 64 && events[events.length - 1] === config);
      assert.ok(new Set(events).size < events.length);
      const distinct = WSOutboundMessageSchema.parse(side.events.distinct_update).message;
      assert.equal(distinct.type, "status");
      assert.equal(distinct.payload.status, "daemon_config_changed");
      assert.equal(side.events.distinct_update.message.payload.subscriptionId, duplicates);
      const notifications = checkReply("notifications", subscribe);
      assert.ok(notifications && ![accepted, duplicates].includes(notifications));
      assert.deepEqual(inbound("notifications").events, []);
      assert.equal(inbound("notifications").notifications, true);
      for (const key of ["release", "cross_release"]) {
        assert.equal(checkReply(key, unsubscribe), inbound(key).subscriptionId);
      }
    } else {
      const replacement = checkReply("replacement", subscribe);
      assert.ok(replacement && replacement !== accepted);
      assert.ok(inbound("replacement").events.includes(config));
      const distinct = WSOutboundMessageSchema.parse(side.events.replacement_update).message;
      assert.equal(distinct.type, "status");
      assert.equal(distinct.payload.status, "daemon_config_changed");
      assert.ok(!Object.hasOwn(side.events.replacement_update.message.payload, "subscriptionId"));
    }

    for (const key of ["invalid_missing", "invalid_non_array", "invalid_notifications"]) {
      const request = side.requests[key];
      assert.equal(request.message.type, `${subscribe}.request`, key);
      assert.equal(WSInboundMessageSchema.safeParse(request).success, false, key);
      assert.equal(safeParseSkippingUnknownVariants(WSInboundMessageSchema, request).success, false, key);
      const reply = outbound(key);
      assert.equal(reply.type, "rpc_error", key);
      assert.equal(reply.payload.requestId, request.message.requestId, key);
      assert.equal(reply.payload.code, "unknown_schema", key);
      assert.ok(reply.payload.error, key);
      assert.ok(!Object.hasOwn(side.replies[key].message.payload, "subscriptionId"), key);
    }
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} event subscription schemas and socket ownership`);
});
