const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { existsSync, readFileSync } = require("node:fs");
const test = require("node:test");
const { configureMacTouchId } = require("../mac-touch-id.cjs");
const { signDirectWithTouchId } = require("./sign-direct-touch-id.cjs");

const team = "ABCD1234EF";
const bundle = "app.pilsner.desktop";
const group = `${team}.${bundle}.webauthn`;
const appPath = "/disposable/Pilsner.app";
const executable = appPath + "/Contents/MacOS/Pilsner";
const cert = Buffer.from("disposable certificate fixture");
const hash = createHash("sha1").update(cert).digest("hex").toUpperCase();
const buildOptions = {
  app: appPath, identity: hash, keychain: "/disposable/keychain",
  platform: "darwin", type: "distribution",
  optionsForFile: () => ({ entitlements: "direct.entitlements.plist", hardenedRuntime: true }),
};

function tools({ groups = [group], failVerification = false, certHash = hash, profileTeam = team,
  application = `${team}.${bundle}`, profileGroups = [`${team}.*`], expired = false,
  allDevices = "true", plistBundle = bundle } = {}) {
  return (file, args, input) => {
    switch (file + " " + args[0]) {
      case "/usr/bin/codesign --display":
        assert.equal(args.at(-1), executable);
        return "signed entitlements";
      case "/usr/bin/codesign --verify":
        assert.equal(args.at(-1), executable);
        assert(args.some(arg => arg.includes('identifier "app.pilsner.desktop"') &&
          arg.includes('anchor apple generic') && arg.includes(`certificate leaf[subject.OU] = "${team}"`)));
        if (failVerification) throw new Error("signer did not match");
        return "";
      case "/usr/bin/plutil -convert":
        assert.equal(input, "signed entitlements");
        return JSON.stringify({ "keychain-access-groups": groups });
      case "/usr/libexec/PlistBuddy -c":
        return args[1] === "Print :CFBundleIdentifier" ? plistBundle : "Pilsner";
      case "/usr/bin/security find-identity":
        assert.equal(args.at(-1), buildOptions.keychain);
        return `   1) ${certHash} "Developer ID Application: Disposable Fixture (${team})"\n`;
      case "/usr/bin/security cms":
        assert.equal(args.at(-1), "/disposable/profile.provisionprofile");
        return "signed profile";
      case "/usr/bin/plutil -extract":
        assert.equal(input, "signed profile");
        return {
          TeamIdentifier: JSON.stringify([profileTeam]),
          ProvisionsAllDevices: allDevices,
          ExpirationDate: expired ? "2000-01-01T00:00:00Z" : "2099-01-01T00:00:00Z",
          Entitlements: JSON.stringify({ "com.apple.application-identifier": application,
            "keychain-access-groups": profileGroups }),
          DeveloperCertificates: `<array><data>\n${cert.toString("base64")}\n</data></array>`,
        }[args[1]];
      default:
        assert.fail(file + " " + args[0]);
    }
  };
}

test("configures the signed direct app from its verified entitlement", () => {
  const calls = [];
  const app = { isPackaged: true, isReady: () => true, configureWebAuthn: options => calls.push(options) };
  const run = tools();
  assert.equal(configureMacTouchId(app, { platform: "darwin", executable, run }), true);
  assert.deepEqual(calls, [{ touchID: { keychainAccessGroup: group } }]);
});

test("unsigned, foreign, unavailable and non-direct environments do not configure Touch ID", () => {
  let calls = 0;
  const app = { isPackaged: true, isReady: () => true, configureWebAuthn: () => calls++ };
  const never = () => { assert.fail("must not read macOS signing data"); };
  const base = { platform: "darwin", executable };
  for (const appOptions of [{ isPackaged: false }, { isReady: () => false }, { configureWebAuthn: undefined }]) {
    assert.equal(configureMacTouchId({ ...app, ...appOptions }, { ...base, run: never }), false);
  }
  for (const platformOptions of [{ mas: true }, { platform: "linux" }]) {
    assert.equal(configureMacTouchId(app, { ...base, ...platformOptions, run: never }), false);
  }
  for (const options of [{ groups: null }, { groups: [] }, { groups: "wrong" },
    { groups: [group, team + ".*"] }, { groups: [team + ".app.pilsner.mac.webauthn"] },
    { failVerification: true }]) {
    assert.equal(configureMacTouchId(app, { ...base, run: tools({ groups: [], ...options }) }), false);
  }
  assert.equal(calls, 0);
});

test("developer signing grants only the outer app its exact group", async () => {
  const profile = "/disposable/profile.provisionprofile";
  let temp;
  await signDirectWithTouchId(buildOptions, { profile, run: tools(), async sign(options) {
    assert.equal(options.provisioningProfile, profile);
    assert.equal(options.preAutoEntitlements, false);
    const main = options.optionsForFile(appPath);
    temp = main.entitlements;
    assert.equal(main.hardenedRuntime, true);
    const xml = readFileSync(temp, "utf8");
    assert(xml.includes(`<string>${group}</string>`));
    assert(xml.includes(`<string>${team}.${bundle}</string>`));
    assert(xml.includes("allow-jit"));
    for (const file of [executable, appPath + "/Contents/Frameworks/Pilsner Helper.app",
      appPath + "/Contents/Resources/bin/pilsner", appPath + "/Contents/Library/LoginItems/Login.app"]) {
      assert.deepEqual(options.optionsForFile(file), buildOptions.optionsForFile(file));
    }
  } });
  assert(!existsSync(temp), "temporary entitlements should be removed");
});

test("invalid profiles and signing targets fail before invoking the signer", async () => {
  const profile = "/disposable/profile.provisionprofile";
  const sign = () => assert.fail("invalid signing request");
  for (const data of [{ profileTeam: "XZYQ1234AB" }, { allDevices: "false" }, { expired: true },
    { profileGroups: ["OTHER12345.*"] }, { certHash: "1".repeat(40) },
    { application: team + ".app.pilsner.mac" }, { plistBundle: "app.pilsner.mac" }]) {
    await assert.rejects(signDirectWithTouchId(buildOptions, { profile, sign, run: tools(data) }),
      { code: "ERR_ASSERTION" });
  }
  for (const opts of [{ platform: "mas" }, { type: "development" }, { identity: "-" },
    { provisioningProfile: "other-profile" }]) {
    await assert.rejects(signDirectWithTouchId({ ...buildOptions, ...opts }, { profile, sign, run: tools() }),
      { code: "ERR_ASSERTION" });
  }
  let temp;
  await assert.rejects(signDirectWithTouchId(buildOptions, { profile, run: tools({ groups: [] }),
    async sign(options) { temp = options.optionsForFile(appPath).entitlements; } }),
  /missing its verified Touch ID group/);
  assert(!existsSync(temp));
});
