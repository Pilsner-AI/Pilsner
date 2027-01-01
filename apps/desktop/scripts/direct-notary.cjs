const { isAbsolute } = require("node:path");
const { execFileSync } = require("node:child_process");

// Electron Builder skips notarization when none of its credential modes is
// configured. Reject that for distribution before compiling any inputs.
function requireDirectNotary(variant, env) {
  if (variant !== "direct") return;
  const appleId = ["APPLE_ID", "APPLE_APP_SPECIFIC_PASSWORD", "APPLE_TEAM_ID"];
  const api = ["APPLE_API_KEY", "APPLE_API_KEY_ID", "APPLE_API_ISSUER"];
  const set = key => typeof env[key] === "string" && env[key].trim().length > 0;
  if (env[appleId[0]] || env[appleId[1]]) {
    if (appleId.every(set)) return;
    throw new Error("Direct distribution requires a complete Apple ID notarization configuration.");
  }
  if (api.some(key => env[key])) {
    if (api.every(set) && isAbsolute(env.APPLE_API_KEY)) return;
    throw new Error("Direct distribution requires complete API notarization settings and an absolute key path.");
  }
  if (set("APPLE_KEYCHAIN_PROFILE")) return;
  throw new Error("Direct distribution requires notarization configuration. Use direct-smoke for local packaging.");
}

function verifyDirectTicket(app, options, run = execFileSync) {
  if (options.type !== "distribution") return;
  if (options.notarize !== true || options.hardenedRuntime !== true) {
    throw new Error("Direct distribution requires hardened runtime and notarization.");
  }
  // The signed application must already carry a ticket before the DMG and ZIP are made.
  run("/usr/bin/xcrun", ["stapler", "validate", app], { stdio: "inherit" });
}

module.exports = { requireDirectNotary, verifyDirectTicket };
