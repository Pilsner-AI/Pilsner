const { execFileSync } = require("node:child_process");
const { existsSync } = require("node:fs");
const { resolve } = require("node:path");
const { getNativeReleaseVersion } = require("../../workspace/packages/app/native-release-version.js");
const { version } = require("../../workspace/package.json");
const { macTarget } = require("./cargo-target.cjs");
const { requireDirectNotary } = require("./direct-notary.cjs");

const variants = new Set(["direct", "direct-smoke", "store-smoke", "mas-dev", "mas"]);
const [variant, ...extra] = process.argv.slice(2);
if (process.platform !== "darwin" || !variants.has(variant) || extra.length) {
  console.error("On macOS: node apps/desktop/scripts/build-macos.cjs direct|direct-smoke|store-smoke|mas-dev|mas");
  process.exit(64);
}

const direct = variant === "direct" || variant === "direct-smoke";
const signing = variant === "mas" || variant === "mas-dev";
const smoke = variant.endsWith("-smoke");
const root = resolve(__dirname, "..");
const workspace = resolve(root, "../workspace");
const run = (file, args, env = process.env) =>
  execFileSync(file, args, { cwd: root, env, stdio: "inherit" });
requireDirectNotary(variant, process.env);
const target = macTarget(process.arch);
const native = getNativeReleaseVersion(version);
const build = process.env.PILSNER_MAC_BUILD_NUMBER ?? native.iosBuildNumber;
if (!/^[1-9][0-9]*(?:\.[1-9][0-9]*){0,2}$/.test(build)) {
  throw new Error("PILSNER_MAC_BUILD_NUMBER must be a positive dotted numeric build version.");
}

const builder = resolve(workspace, "node_modules/.bin/electron-builder");
if (!existsSync(builder)) throw new Error("Install apps/workspace dependencies first (npm ci).");
const args = [
  "--config", direct ? "electron-builder.yml" : "macos/electron-builder.store.json",
  "--mac", ...(smoke ? ["dir"] : direct ? ["dmg", "zip"] : [variant]),
  variant === "mas" ? "--universal" : "--" + process.arch, "--publish", "never",
  "--config.extraMetadata.version=" + version,
  "--config.mac.bundleShortVersion=" + native.appVersion,
  "--config.mac.bundleVersion=" + build,
  "--config.directories.output=release/" + variant,
];
if (smoke) args.push("--config.mac.identity=-", "--config.mac.hardenedRuntime=false", "--config.mac.notarize=false");
if (signing) {
  const profile = process.env.PILSNER_MAC_PROVISIONING_PROFILE;
  if (!profile || !existsSync(resolve(profile))) {
    throw new Error("Set PILSNER_MAC_PROVISIONING_PROFILE to the matching .provisionprofile.");
  }
  args.push("--config.forceCodeSigning=true", "--config.mas.provisioningProfile=" + resolve(profile));
}
const touchIdProfile = process.env.PILSNER_MAC_TOUCH_ID_PROFILE;
if (variant === "direct" && touchIdProfile) {
  const profile = resolve(touchIdProfile);
  if (!existsSync(profile)) throw new Error("Pass an existing Developer ID profile for direct Touch ID.");
  // The child runs from apps/desktop; preserve the caller's profile path.
  process.env.PILSNER_MAC_TOUCH_ID_PROFILE = profile;
  args.push("--config.mac.sign=./macos/sign-direct-touch-id.cjs");
}
if (direct) {
  args.push(
    "--config.afterSign=./macos/verify-direct-bundle.cjs",
    "--config.mac.entitlements=macos/direct.entitlements.plist",
    "--config.mac.entitlementsInherit=macos/direct.entitlements.plist",
  );
  if (!smoke) args.push(
    "--config.forceCodeSigning=true", "--config.mac.type=distribution",
    "--config.mac.hardenedRuntime=true", "--config.mac.notarize=true",
  );
  run("npm", ["run", "build:renderer"]);
  run("npm", ["run", "build:host", "--", "--target", target]);
  run("npm", ["run", "build:engine", "--", "--target", target]);
} else {
  // The Store build uses the browser renderer and its Wasm projection.
  run("npm", ["--prefix", workspace, "run", "build:web"], {
    ...process.env, PASEO_WEB_PLATFORM: "", PILSNER_STORE_CLIENT: "1",
  });
}
// The installer runs as root; its application must be readable by every user.
const originalMask = process.umask();
try {
  if (!direct) process.umask(0o022);
  run(builder, args);
} finally {
  process.umask(originalMask);
}
