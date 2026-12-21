#!/usr/bin/env node
// Compare captured provider mode icons with the frozen Paseo compatibility function.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { withPinnedClients } from "./pinned_clients.mjs";

const [deps, release, main, capture] = process.argv.slice(2);
assert.ok(deps && release && main && capture,
  "usage: mode_icons_codec.mjs DEPS PASEO_0201 PASEO_0213 CAPTURE_JSON");
const { legacy, modern } = JSON.parse(readFileSync(capture, "utf8"));
const { transform } = createRequire(resolve(deps, "package.json"))("esbuild");
const pins = {
  "0.20.1": [release, "ccec0727196aa4790a681349656ac01bdd51100e"],
  main: [main, "78ce8ef31e010c3aaa8045b946b644d2a57e6db1"],
};

async function loadDowngrade(label) {
  const [repo, sha] = pins[label];
  const source = execFileSync("/usr/bin/git", ["-C", resolve(repo), "show",
    `${sha}:packages/server/src/server/session/provider/provider-catalog-session.ts`,
  ], { encoding: "utf8", timeout: 10_000 });
  const whitelist = source.match(/^const LEGACY_MODE_ICONS = [\s\S]+?^\]\);$/m)?.[0];
  const method = source.match(/^  private downgradeModeIconsForClient[\s\S]+?^  \}/m)?.[0];
  assert.ok(whitelist && method, "pinned mode icon downgrade source not found");
  const { code } = await transform(`${whitelist}\nexport ${method.trimStart().replace("private ", "function ")}`,
    { loader: "ts", format: "esm" });
  return import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);
}

await withPinnedClients(deps, release, main, async (label, { WSOutboundMessageSchema }) => {
  const { downgradeModeIconsForClient } = await loadDowngrade(label);
  const payload = (side, key, type) => {
    const message = WSOutboundMessageSchema.parse(side[key]).message;
    assert.equal(message.type, type, key);
    return message.payload;
  };
  const snapshotType = "get_providers_snapshot_response";
  let changed = false;
  function compareModes(actual, input) {
    assert.deepEqual(downgradeModeIconsForClient(input, true), input);
    const expected = downgradeModeIconsForClient(input, false);
    assert.deepEqual(actual, expected);
    changed ||= expected.some((mode, index) => mode.icon !== input[index].icon);
  }

  const currentModes = payload(modern, "modes", "list_provider_modes_response");
  const legacyModes = payload(legacy, "modes", "list_provider_modes_response");
  assert.equal(legacyModes.provider, currentModes.provider);
  assert.ok(currentModes.modes.length);
  compareModes(legacyModes.modes, currentModes.modes);
  assert.ok(changed, "mode list did not exercise a custom icon");

  for (const key of ["raw", "compact", "live", "changed_compact"]) {
    changed = false;
    const type = key === "live" ? "providers_snapshot_update" : snapshotType;
    const current = payload(modern, key, type);
    const previous = payload(legacy, key, type);
    const compact = key === "compact" || key === "changed_compact";
    if (key !== "live") {
      assert.equal(Boolean(current.compactSnapshot), compact, key);
      assert.equal(Boolean(previous.compactSnapshot), compact, key);
    }
    const entries = data => (data.compactSnapshot ?? data).entries;
    const modernEntries = entries(current);
    const legacyEntries = new Map(entries(previous).map(entry => [entry.provider, entry]));
    assert.deepEqual([...legacyEntries.keys()].sort(), modernEntries.map(entry => entry.provider).sort(), key);
    for (const entry of modernEntries) {
      compareModes(legacyEntries.get(entry.provider).modes ?? [], entry.modes ?? []);
    }
    assert.ok(changed, `${key} did not exercise a custom icon`);
  }
  const hashes = [];
  for (const side of [legacy, modern]) {
    const first = payload(side, "compact", snapshotType);
    const reuse = payload(side, "reuse", snapshotType);
    const edited = payload(side, "changed_compact", snapshotType);
    assert.ok(first.snapshotHash && edited.snapshotHash);
    assert.equal(reuse.snapshotHash, first.snapshotHash);
    assert.equal(reuse.notModified, true);
    assert.deepEqual(reuse.entries, []);
    assert.equal(reuse.compactSnapshot, undefined);
    assert.notEqual(edited.snapshotHash, first.snapshotHash);
    hashes.push([first.snapshotHash, edited.snapshotHash]);
  }
  assert.notEqual(hashes[0][0], hashes[1][0]);
  assert.notEqual(hashes[0][1], hashes[1][1]);
  console.log(`PASS: Paseo ${label === "main" ? "0.21.3" : label} mode icon projection and catalog schemas`);
});
