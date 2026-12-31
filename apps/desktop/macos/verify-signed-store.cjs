const assert = require("node:assert/strict");
const { closeSync, constants, fchmodSync, fstatSync, openSync } = require("node:fs");
const { join } = require("node:path");
const verifyBundle = require("./verify-store-bundle.cjs");

function prepareEmbeddedProfile(bundle) {
  // Signing copies the profile's private input mode. Only its bundled copy ships.
  const profile = join(bundle, "Contents", "embedded.provisionprofile");
  const fd = openSync(profile, constants.O_RDONLY | constants.O_NOFOLLOW);
  try {
    const stat = fstatSync(fd);
    assert(stat.isFile() && stat.nlink === 1, "Expected a standalone embedded profile");
    fchmodSync(fd, 0o644);
  } finally {
    closeSync(fd);
  }
}

module.exports = context => {
  if (context.electronPlatformName === "mas") {
    const bundle = join(context.appOutDir, context.packager.appInfo.productFilename + ".app");
    prepareEmbeddedProfile(bundle);
  }
  verifyBundle(context);
};
module.exports.prepareEmbeddedProfile = prepareEmbeddedProfile;
