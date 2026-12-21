#!/usr/bin/env node
// Validate loopback captures against both frozen Paseo wire schemas and visibility rules.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: provider_visibility_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const views = JSON.parse(readFileSync(capture, "utf8"));
const { transform } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function pinnedVisibility(label) {
  const [repo, sha] = pins[label];
  const source = name => execFileSync("/usr/bin/git", ["-C", resolve(repo), "show", `${sha}:${name}`],
    { encoding: "utf8", timeout: 10_000 });
  const session = source("packages/server/src/server/session.ts");
  const whitelist = session.match(/^const LEGACY_PROVIDER_IDS = .*;$/m)?.[0];
  const floor = session.match(/^const MIN_VERSION_ALL_PROVIDERS = .*;$/m)?.[0];
  const versions = session.match(/^function isAppVersionAtLeast\([\s\S]*?^function clientSupportsAllProviders\([\s\S]*?^\}/m)?.[0];
  const visible = session.match(/^  private isProviderVisibleToClient\([\s\S]*?^  \}/m)?.[0];
  assert.ok(whitelist && floor && versions && visible, "pinned visibility source not found");
  const { code } = await transform([
    source("packages/protocol/src/client-capabilities.ts"), whitelist, floor, versions,
    `export ${visible.trimStart().replace("private ", "function ")}`,
  ].join("\n"), { loader: "ts", format: "esm" });
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

const expectedViews = {
  missing: [undefined, false, false],
  old: ["0.1.44", false, false],
  explicit: [undefined, true, true],
  floor: ["0.1.45", false, true],
  prerelease: ["0.1.45-beta.4", false, true],
  old_explicit: ["0.1.44", true, true],
};

await withPinnedClients(deps, release, main, async (label, { WSInboundMessageSchema, WSOutboundMessageSchema }) => {
  const { CLIENT_CAPS, isProviderVisibleToClient } = await pinnedVisibility(label);
  const modern = WSOutboundMessageSchema.parse(views.explicit_raw.replies.catalog).message.payload.entries;
  const modernAgents = WSOutboundMessageSchema.parse(views.explicit_raw.replies.agents).message.payload.entries;
  let client;
  for (const [label, [version, flag, inclusive]] of Object.entries(expectedViews)) {
    for (const compact of [false, true]) {
      const name = `${label}_${compact ? "compact" : "raw"}`;
      const view = views[name];
      const rawHello = view.requests.hello;
      const hello = WSInboundMessageSchema.parse(rawHello);
      assert.equal(hello.type, "hello");
      assert.ok(!Object.hasOwn(rawHello, "auth"));
      assert.equal(hello.appVersion, version);
      assert.equal(hello.capabilities[CLIENT_CAPS.allProviders] === true, flag);
      assert.equal(hello.capabilities[CLIENT_CAPS.compactProviderSnapshots] === true, compact);
      client ??= hello.clientId;
      assert.equal(hello.clientId, client);
      const source = {};
      const visible = provider => isProviderVisibleToClient.call({
        supports(cap) { return hello.capabilities[cap] === true; },
        delivery: { currentSource: source }, clientSources: new Map([[source, hello]]),
      }, provider);
      assert.equal(visible("pi"), inclusive, name);
      const expectedCatalog = modern.map(row => row.provider).filter(visible);
      const expectedAgents = modernAgents.filter(row => visible(row.agent.provider));
      const get = (key, kind) => {
        const inbound = WSInboundMessageSchema.parse(view.requests[key]).message;
        const outbound = WSOutboundMessageSchema.parse(view.replies[key]).message;
        assert.equal(outbound.type, kind, key);
        assert.equal(outbound.payload.requestId, inbound.requestId, key);
        return outbound.payload;
      };
      const catalog = get("catalog", "get_providers_snapshot_response");
      const items = body => (body.compactSnapshot ?? body).entries.map(row => row.provider);
      assert.deepEqual(items(catalog).sort(), expectedCatalog.sort(), name);
      if (compact) {
        const cached = get("cached", "get_providers_snapshot_response");
        assert.ok(catalog.snapshotHash);
        assert.equal(cached.snapshotHash, catalog.snapshotHash);
        assert.equal(cached.notModified, true);
        assert.deepEqual(cached.entries, []);
      }
      const agents = get("agents", "fetch_agents_response");
      const ids = rows => rows.map(row => row.agent.id).sort();
      assert.deepEqual(ids(agents.entries), ids(expectedAgents), name);
      if (!view.replies.sync) continue;
      const foreignHash = get("foreign_hash", "get_providers_snapshot_response");
      assert.equal(foreignHash.snapshotHash, catalog.snapshotHash);
      assert.notEqual(foreignHash.notModified, true);
      assert.deepEqual(items(foreignHash).sort(), expectedCatalog);
      const sync = get("sync", "fetch_agents_response");
      const reset = get("foreign_cursor", "fetch_agents_response");
      const unchanged = get("own_cursor", "fetch_agents_response");
      assert.equal(reset.sync.mode, "snapshot");
      assert.equal(reset.sync.generation, sync.sync.generation);
      assert.deepEqual(ids(reset.entries), ids(expectedAgents));
      assert.equal(unchanged.sync.mode, "changes");
      assert.deepEqual(unchanged.entries, []);
      assert.deepEqual(Object.keys(view.events).sort(), inclusive ? ["codex", "pi"] : ["codex"]);
      for (const [provider, frame] of Object.entries(view.events)) {
        const event = WSOutboundMessageSchema.parse(frame).message;
        assert.equal(event.type, "agent_update");
        assert.equal(event.payload.generation, sync.sync.generation);
        assert.equal(event.payload.subscriptionId, sync.subscriptionId);
        assert.equal(event.payload.agent.provider, provider);
      }
    }
  }
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} provider visibility rules and wire schemas`);
});
