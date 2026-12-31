// Modified for Pilsner: stable builds must upgrade every beta on every ABI.
const versionPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.([1-9]\d*))?$/;
const stableBuildSlot = 999;
const FDROID_ABI_VERSION_CODE_SUFFIXES = {
  "armeabi-v7a": 1,
  "arm64-v8a": 2,
  x86: 3,
  x86_64: 4,
};

function getNativeReleaseVersion(version, iosRevision, androidRevision) {
  const match = versionPattern.exec(version);
  if (!match) {
    throw new Error(`Cannot derive native release version from unsupported version: ${version}`);
  }

  const [, majorText, minorText, patchText, betaText] = match;
  const major = Number(majorText);
  const minor = Number(minorText);
  const patch = Number(patchText);
  const betaNumber = betaText === undefined ? null : Number(betaText);

  if (minor > 99 || patch > 99) {
    throw new Error(`Cannot derive collision-free native version from: ${version}`);
  }
  if (betaNumber !== null && betaNumber >= stableBuildSlot) {
    throw new Error(`Beta number must be between 1 and 998: ${version}`);
  }

  const slot = betaNumber ?? stableBuildSlot;
  // Preserve slots 1-4 for F-Droid splits and 5-9 for production beta rebuilds.
  const core = major * 10_000 + minor * 100 + patch;
  if (androidRevision !== undefined && (betaNumber === null ||
    typeof androidRevision !== "string" || !/^[1-5]$/.test(androidRevision))) {
    throw new Error("An Android rebuild requires a beta and a revision from 1 to 5");
  }
  const baseVersionCode = (core * 1_000 + slot) * 10;
  if (
    !Number.isSafeInteger(baseVersionCode) ||
    core <= 0 ||
    baseVersionCode + 9 > 2_100_000_000
  ) {
    throw new Error(`Derived Android versionCode is out of range: ${baseVersionCode}`);
  }

  const iosBuildNumber = (major * 1_000_000 + minor * 1_000 + patch) * 1_000 + slot;
  if (!Number.isSafeInteger(iosBuildNumber)) {
    throw new Error(`Derived iOS buildNumber is out of range: ${iosBuildNumber}`);
  }
  // Rebuilds of one beta must sort below the next beta and the stable slot.
  if (iosRevision !== undefined && (betaNumber === null || !/^[1-9]\d?$/.test(iosRevision))) {
    throw new Error("An iOS rebuild requires a beta and a revision from 1 to 99");
  }

  return {
    appVersion: `${major}.${minor}.${patch}`,
    androidVersionCode: baseVersionCode + (androidRevision === undefined ? 0 : 4 + Number(androidRevision)),
    iosBuildNumber: iosRevision === undefined ? String(iosBuildNumber) : `${iosBuildNumber}.${iosRevision}`,
  };
}

function getFdroidVersionCodes(version) {
  const { androidVersionCode } = getNativeReleaseVersion(version);
  return Object.entries(FDROID_ABI_VERSION_CODE_SUFFIXES).map(([abi, suffix]) => ({
    abi,
    versionCode: androidVersionCode + suffix,
  }));
}

module.exports = {
  FDROID_ABI_VERSION_CODE_SUFFIXES,
  getFdroidVersionCodes,
  getNativeReleaseVersion,
};
