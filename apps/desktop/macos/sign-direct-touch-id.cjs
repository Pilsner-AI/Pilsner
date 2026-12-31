const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { directBundleId, groupFor, keychainGroups, systemTool, verifiedGroup } = require("../mac-touch-id.cjs");

function signingIdentity(opts, run) {
  assert.match(opts.identity ?? "", /^[A-Fa-f0-9]{40}$/, "A resolved Developer ID certificate fingerprint is required");
  const hash = opts.identity.toUpperCase();
  const identities = run("/usr/bin/security", ["find-identity", "-v", "-p", "codesigning",
    ...(opts.keychain ? [opts.keychain] : [])]);
  const matches = identities.split("\n").map(line =>
    /^\s*\d+\)\s+([A-F0-9]{40})\s+"Developer ID Application: .+ \(([A-Z0-9]{10})\)"\s*$/i.exec(line))
    .filter(match => match?.[1].toUpperCase() === hash);
  assert.equal(matches.length, 1, "The selected certificate is not a valid Developer ID Application identity");
  assert(groupFor(matches[0][2]), "Invalid Developer ID team");
  return { hash, team: matches[0][2] };
}

function profileGrant(path, { hash, team }, run) {
  const cms = run("/usr/bin/security", ["cms", "-D", "-i", path]);
  const extract = (key, format) => run("/usr/bin/plutil", ["-extract", key, format, "-o", "-", "--", "-"], cms).trim();
  assert.deepEqual(JSON.parse(extract("TeamIdentifier", "json")), [team], "Touch ID profile team mismatch");
  assert.equal(extract("ProvisionsAllDevices", "raw"), "true", "A Developer ID provisioning profile is required");
  assert(Date.parse(extract("ExpirationDate", "raw")) > Date.now(), "Touch ID profile is expired");
  const group = groupFor(team);
  const grants = JSON.parse(extract("Entitlements", "json"));
  assert.equal(grants["com.apple.application-identifier"], `${team}.${directBundleId}`,
    "Touch ID profile must authorize the exact direct application");
  assert(Array.isArray(grants[keychainGroups]) &&
    [group, `${team}.*`].some(value => grants[keychainGroups].includes(value)),
  "Touch ID profile does not authorize the WebAuthn keychain group");
  const certs = [...extract("DeveloperCertificates", "xml1").matchAll(/<data>([A-Za-z0-9+/=\s]+)<\/data>/g)];
  assert(certs.some(([, bytes]) => createHash("sha1").update(Buffer.from(bytes, "base64"))
    .digest("hex").toUpperCase() === hash), "Touch ID profile does not authorize the selected certificate");
  return group;
}

async function signDirectWithTouchId(opts, { run = systemTool, sign, profile = process.env.PILSNER_MAC_TOUCH_ID_PROFILE } = {}) {
  assert(opts.platform === "darwin" && opts.type === "distribution" && profile && !opts.provisioningProfile,
    "Touch ID signing is only available for the direct Developer ID distribution target");
  const contents = join(opts.app, "Contents");
  // osx-sign keeps an already embedded profile instead of replacing it.
  assert(!existsSync(join(contents, "embedded.provisionprofile")), "Touch ID signing requires a fresh direct bundle");
  const info = join(contents, "Info.plist");
  const readInfo = key => run("/usr/libexec/PlistBuddy", ["-c", "Print :" + key, info]).trim();
  const bundleId = readInfo("CFBundleIdentifier");
  assert.equal(bundleId, directBundleId, "Touch ID cannot sign a different application");
  const file = readInfo("CFBundleExecutable");
  assert.match(file, /^[a-zA-Z0-9 ._-]+$/);
  assert(file !== "." && file !== "..");
  const identity = signingIdentity(opts, run);
  const group = profileGrant(profile, identity, run);
  const dir = mkdtempSync(join(tmpdir(), "pilsner-sign-"));
  const appEntitlements = join(dir, "direct-touch-id.plist");
  const checkedIn = join(__dirname, "direct.entitlements.plist");
  try {
    const base = readFileSync(checkedIn, "utf8");
    assert(!base.includes(keychainGroups) && base.includes("</dict>"));
    writeFileSync(appEntitlements, base.replace("</dict>",
      `  <key>com.apple.application-identifier</key>\n  <string>${identity.team}.${directBundleId}</string>\n` +
      `  <key>${keychainGroups}</key>\n  <array><string>${group}</string></array>\n</dict>`),
    { mode: 0o600 });
    const signApp = sign ?? require("../../workspace/node_modules/@electron/osx-sign").signAsync;
    await signApp({
      ...opts, provisioningProfile: profile, preAutoEntitlements: false,
      optionsForFile(file) {
        const baseOptions = opts.optionsForFile(file);
        return file === opts.app ? { ...baseOptions, entitlements: appEntitlements } : baseOptions;
      },
    });
    assert.equal(verifiedGroup(join(contents, "MacOS", file), run), group,
      "The signed direct executable is missing its verified Touch ID group");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// Electron Builder passes its MacPackager as the second argument.
module.exports = opts => signDirectWithTouchId(opts);
module.exports.signDirectWithTouchId = signDirectWithTouchId;
