import { describe, expect, it } from "vitest";

const {
  FDROID_ABI_VERSION_CODE_SUFFIXES,
  getFdroidVersionCodes,
  getNativeReleaseVersion,
} = require("./native-release-version");

describe("native release version", () => {
  it("reserves the final iOS build slot for a stable release", () => {
    expect(getNativeReleaseVersion("0.2.6")).toEqual({
      appVersion: "0.2.6",
      androidVersionCode: 2_069_990,
      iosBuildNumber: "2006999",
    });
  });

  it("gives each beta a unique iOS build slot under the stable app version", () => {
    expect(getNativeReleaseVersion("0.2.6-beta.2")).toEqual({
      appVersion: "0.2.6",
      androidVersionCode: 2_060_020,
      iosBuildNumber: "2006002",
    });
  });

  it("rejects beta numbers that consume the stable iOS build slot", () => {
    expect(() => getNativeReleaseVersion("0.2.6-beta.999")).toThrow(
      "Beta number must be between 1 and 998",
    );
  });

  it("derives one F-Droid version code per published ABI", () => {
    expect(FDROID_ABI_VERSION_CODE_SUFFIXES).toEqual({
      "armeabi-v7a": 1,
      "arm64-v8a": 2,
      x86: 3,
      x86_64: 4,
    });
    expect(getFdroidVersionCodes("0.5.0")).toEqual([
      { abi: "armeabi-v7a", versionCode: 5_009_991 },
      { abi: "arm64-v8a", versionCode: 5_009_992 },
      { abi: "x86", versionCode: 5_009_993 },
      { abi: "x86_64", versionCode: 5_009_994 },
    ]);
  });

  it("upgrades from every prior ABI to every next build, including stable promotion", () => {
    let maximum = 10_004; // Legacy 0.1.0 x86_64 build.
    for (const version of [
      "0.2.0-beta.1", "0.2.0-beta.2", "0.2.0-beta.998", "0.2.0",
      "0.2.1-beta.1", "0.2.99", "0.3.0-beta.1", "0.99.99", "1.0.0-beta.1", "20.99.99",
    ]) {
      const codes = [
        getNativeReleaseVersion(version).androidVersionCode,
        ...getFdroidVersionCodes(version).map((entry: { versionCode: number }) => entry.versionCode),
      ];
      expect(new Set(codes).size).toBe(5);
      expect(Math.min(...codes)).toBeGreaterThan(maximum);
      maximum = Math.max(...codes);
      expect(maximum).toBeLessThanOrEqual(2_100_000_000);
    }
  });

  it.each(["0.2.0-beta.0", "0.2.0-beta.01", "0.02.0", "1.0.100", "1.100.0", "21.0.0"])(
    "refuses ambiguous or unrepresentable native version %s",
    (version) => expect(() => getNativeReleaseVersion(version)).toThrow(),
  );
});
