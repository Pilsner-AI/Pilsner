const assert = require("node:assert/strict");
const { test } = require("node:test");
const { requireDirectNotary, verifyDirectTicket } = require("./direct-notary.cjs");

test("only distributable Direct fails without a notarization method", () => {
  for (const variant of ["direct-smoke", "store-smoke", "mas-dev", "mas"]) {
    assert.doesNotThrow(() => requireDirectNotary(variant, {}));
  }
  assert.throws(() => requireDirectNotary("direct", {}), /requires notarization/);
  assert.throws(() => requireDirectNotary("direct", { APPLE_KEYCHAIN_PROFILE: " " }), /requires notarization/);
});

test("does not silently fall through a higher-priority partial credential mode", () => {
  const fallback = { APPLE_KEYCHAIN_PROFILE: "synthetic" };
  assert.throws(() => requireDirectNotary("direct", { ...fallback, APPLE_ID: "synthetic" }), /complete Apple ID/);
  assert.throws(() => requireDirectNotary("direct", { ...fallback, APPLE_API_KEY_ID: "synthetic" }), /complete API/);
  assert.throws(
    () => requireDirectNotary("direct", { APPLE_API_KEY: "fixture", APPLE_API_KEY_ID: "a", APPLE_API_ISSUER: "b" }),
    /absolute key path/,
  );
});

test("accepts each fully configured method without accessing credentials", () => {
  for (const env of [
    { APPLE_KEYCHAIN_PROFILE: "synthetic" },
    { APPLE_ID: "synthetic", APPLE_APP_SPECIFIC_PASSWORD: "synthetic", APPLE_TEAM_ID: "synthetic" },
    { APPLE_API_KEY: "/fictional/fixture", APPLE_API_KEY_ID: "a", APPLE_API_ISSUER: "b" },
  ]) assert.doesNotThrow(() => requireDirectNotary("direct", env));
});

test("distribution rejects an unstapled app even after signing; local smoke stays offline", () => {
  const app = "/test path/Pilsner.app";
  const dist = { type: "distribution", notarize: true, hardenedRuntime: true };
  const reject = (tool, args) => {
    assert.equal(tool, "/usr/bin/xcrun");
    assert.deepEqual(args, ["stapler", "validate", app]);
    throw new Error("ticket absent");
  };
  assert.throws(() => verifyDirectTicket(app, dist, reject), /ticket absent/);
  for (const key of ["notarize", "hardenedRuntime"]) {
    assert.throws(() => verifyDirectTicket(app, { ...dist, [key]: false }, reject), /requires hardened/);
  }
  verifyDirectTicket(app, { identity: "-", notarize: false }, reject);
});
