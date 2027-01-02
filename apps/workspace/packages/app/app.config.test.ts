// Modified for Pilsner: verify the Pilsner iOS icon bundle during prebuild.
import { createRequire } from "node:module";
import { afterEach, describe, expect, it } from "vitest";

// Load the copies the Expo CLI uses for prebuild, not older hoisted ones.
const requireFromExpo = createRequire(require.resolve("expo/package.json"));
const requireFromExpoCli = createRequire(requireFromExpo.resolve("@expo/cli/package.json"));
const { getPrebuildConfigAsync } = requireFromExpoCli("@expo/prebuild-config");
const { compileModsAsync } = requireFromExpoCli(
  "@expo/config-plugins/build/plugins/mod-compiler.js",
);

interface ManifestEntry {
  $: Record<string, string>;
}

const originalFdroidFlag = process.env.PASEO_FDROID_BUILD;

async function resolveAndroidMods() {
  const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["android"] });
  await compileModsAsync(exp, {
    projectRoot: __dirname,
    introspect: true,
    platforms: ["android"],
    assertMissingModProviders: false,
  });
  return exp._internal.modResults.android;
}

interface StyleItem {
  $: { name: string };
  _: string;
}

interface StyleGroup {
  $: { name: string };
  item?: StyleItem[];
}

async function resolveAndroidAppThemeItems(): Promise<Record<string, string>> {
  const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["android"] });
  await compileModsAsync(exp, {
    projectRoot: __dirname,
    introspect: true,
    platforms: ["android"],
    assertMissingModProviders: false,
  });
  const styles: StyleGroup[] = exp._internal.modResults.android.styles.resources.style;
  const appTheme = styles.find((style) => style.$.name === "AppTheme");
  return Object.fromEntries((appTheme?.item ?? []).map((item) => [item.$.name, item._]));
}

it("isolates the GitHub Android profile from the Play package and Firebase configuration", async () => {
  const { execFileSync } = await import("node:child_process");
  const { dirname, join } = await import("node:path");
  const cli = join(dirname(require.resolve("expo/package.json")), "bin/cli");
  // Each invocation mirrors prebuild in its own process; Expo caches evaluated config modules.
  const readProfile = (github: boolean) => JSON.parse(execFileSync(process.execPath,
    [cli, "config", "--type", "public", "--json"], {
      cwd: __dirname,
      env: {
        ...process.env,
        APP_VARIANT: "production",
        EXPO_OFFLINE: "1",
        EXPO_NO_TELEMETRY: "1",
        PILSNER_ANDROID_GITHUB_BUILD: github ? "1" : "0",
        PILSNER_GOOGLE_SERVICES_FILE_PROD: "./not-for-github.json",
      },
    }).toString());
  const github = readProfile(true);
  const play = readProfile(false);
  expect(github.name).toBe("Pilsner (GitHub)");
  expect(github.scheme).toBe("pilsner-github");
  expect(github.android.package).toBe("app.pilsner.mobile.github");
  expect(github.android.googleServicesFile).toBeUndefined();
  expect(github.android.allowBackup).toBe(false);
  expect(github.updates).toEqual({ enabled: false });
  expect(play.android.package).toBe("app.pilsner.mobile");
  expect(play.scheme).toBe("pilsner");
  expect(play.android.googleServicesFile).toBe("./not-for-github.json");
  expect(play.android.versionCode).toBe(github.android.versionCode);
});

describe("Android app config", () => {
  afterEach(() => {
    if (originalFdroidFlag === undefined) {
      delete process.env.PASEO_FDROID_BUILD;
    } else {
      process.env.PASEO_FDROID_BUILD = originalFdroidFlag;
    }
  });

  it("disables backup and device transfer without blocking local HTTP hosts", async () => {
    const { application } = (await resolveAndroidMods()).manifest.manifest;
    expect(application[0].$).toMatchObject({
      "android:allowBackup": "false",
      "android:fullBackupContent": "@xml/pilsner_full_backup_rules",
      "android:dataExtractionRules": "@xml/pilsner_data_extraction_rules",
      "android:usesCleartextTraffic": "true",
    });
  }, 30_000);

  it.each([
    ["Google Play", "0"],
    ["F-Droid", "1"],
  ])(
    "%s build installs on devices without a camera",
    async (_build, fdroidFlag) => {
      process.env.PASEO_FDROID_BUILD = fdroidFlag;
      const manifest = (await resolveAndroidMods()).manifest.manifest;
      const permissions = (manifest["uses-permission"] ?? []).map(
        (entry: ManifestEntry) => entry.$["android:name"],
      );
      const features = (manifest["uses-feature"] ?? []).map((entry: ManifestEntry) => entry.$);

      expect(permissions).toContain("android.permission.CAMERA");
      expect(features).toEqual(
        expect.arrayContaining([
          { "android:name": "android.hardware.camera", "android:required": "false" },
          { "android:name": "android.hardware.camera.autofocus", "android:required": "false" },
        ]),
      );
    },
    30_000,
  );

  // Without it, a dark device paints AppCompat's #303030 between the splash and the first screen.
  it("paints the app window in the splash colour", async () => {
    const appTheme = await resolveAndroidAppThemeItems();
    expect(appTheme["android:windowBackground"]).toBe("@color/splashscreen_background");
  }, 30_000);

  it.each([
    ["Google Play", "0"],
    ["F-Droid", "1"],
  ])(
    "%s release enables code and resource shrinking through prebuild",
    async (_build, fdroidFlag) => {
      process.env.PASEO_FDROID_BUILD = fdroidFlag;
      const android = await resolveAndroidMods();

      expect(android.gradleProperties).toEqual(
        expect.arrayContaining([
          { type: "property", key: "android.enableMinifyInReleaseBuilds", value: "true" },
          { type: "property", key: "android.enableShrinkResourcesInReleaseBuilds", value: "true" },
        ]),
      );
    },
    30_000,
  );
});

it("follows system rotation on Android", async () => {
  const manifest = (await resolveAndroidMods()).manifest.manifest;
  const activity = manifest.application[0].activity.find(
    (entry: ManifestEntry) => entry.$["android:name"] === ".MainActivity",
  );
  expect(activity.$["android:screenOrientation"]).toBe("unspecified");
}, 30_000);

it("shares one App Store record across iPhone, iPad and the Mac Store client", async () => {
  const previous = process.env.APP_VARIANT;
  try {
    process.env.APP_VARIANT = "production";
    const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["ios"] });
    const mac = require("../../../desktop/macos/electron-builder.store.json");
    expect(exp.ios.bundleIdentifier).toBe("app.pilsner.mobile");
    expect(exp.ios.supportsTablet).toBe(true);
    expect(mac.appId).toBe(exp.ios.bundleIdentifier);
    expect(mac.productName).toBe(exp.name);
  } finally {
    if (previous === undefined) delete process.env.APP_VARIANT;
    else process.env.APP_VARIANT = previous;
  }
}, 30_000);

it("declares review content on both Store clients and paired device IDs only on mobile", async () => {
  const { readFileSync } = await import("node:fs");
  const { resolve } = await import("node:path");
  const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["ios"] });
  const desktop = resolve(__dirname, "../../../desktop");
  const mac = require("../../../desktop/macos/electron-builder.store.json");
  const resource = mac.extraResources.find((entry: { to: string }) => entry.to === "PrivacyInfo.xcprivacy");
  const plist = requireFromExpo("@expo/plist").default;
  const store = plist.parse(readFileSync(resolve(desktop, resource.from), "utf8"));
  const content = {
    NSPrivacyCollectedDataType: "NSPrivacyCollectedDataTypeOtherUserContent",
    NSPrivacyCollectedDataTypeLinked: true,
    NSPrivacyCollectedDataTypeTracking: false,
    NSPrivacyCollectedDataTypePurposes: ["NSPrivacyCollectedDataTypePurposeAppFunctionality"],
  };
  expect(store.NSPrivacyTracking).toBe(false);
  expect(store.NSPrivacyCollectedDataTypes).toEqual([content]);
  expect(exp.ios.privacyManifests.NSPrivacyTracking).toBe(false);
  expect(exp.ios.privacyManifests.NSPrivacyCollectedDataTypes).toEqual([
    { ...content, NSPrivacyCollectedDataType: "NSPrivacyCollectedDataTypeDeviceID" },
    content,
  ]);
}, 30_000);

it("preserves local host access and all orientations on iPhone and iPad", async () => {
  const { mkdtemp, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const root = await mkdtemp(join(tmpdir(), "paseo-ios-config-"));
  try {
    const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["ios"] });
    await compileModsAsync(exp, {
      projectRoot: root,
      introspect: true,
      platforms: ["ios"],
      assertMissingModProviders: false,
    });
    const plist = exp._internal.modResults.ios.infoPlist;
    expect(plist.NSLocalNetworkUsageDescription).toMatch(/Pilsner host.*local network/i);
    expect(plist.NSCameraUsageDescription).toMatch(/pairing QR codes and take photos to attach to drafts/);
    const orientations = [
      "UIInterfaceOrientationPortrait",
      "UIInterfaceOrientationPortraitUpsideDown",
      "UIInterfaceOrientationLandscapeLeft",
      "UIInterfaceOrientationLandscapeRight",
    ];
    expect(plist.UISupportedInterfaceOrientations).toEqual(orientations);
    expect(plist["UISupportedInterfaceOrientations~ipad"]).toEqual(orientations);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}, 30_000);

// Scene startup is the integration boundary for the iOS keyboard window.
describe("hardware keyboard scene integration", () => {
  it("installs observation after Expo creates the scene window and is idempotent", () => {
    const {
      configureHardwareKeyboardAppDelegate,
    } = require("./modules/paseo-hardware-keyboard/app.plugin.js");
    const source =
      "import Expo\nclass Scene {\n  super.scene(scene, willConnectTo: session, options: connectionOptions)\n}\n";
    const configured = configureHardwareKeyboardAppDelegate(source);
    expect(configured).toContain("import PaseoHardwareKeyboard");
    expect(configured).toContain("PaseoHardwareKeyboardWindow.observing(window)");
    expect(configured.indexOf("super.scene")).toBeLessThan(
      configured.indexOf(".observing(window)"),
    );
    expect(configureHardwareKeyboardAppDelegate(configured)).toBe(configured);
  });
});

// Android Bold text bolds unstyled text at draw time after React Native measured it
// unbolded, which clips trailing words (#4057, #10152, #10850). The activity must opt out
// with a sparse Configuration() so other configuration fields still update live.
describe("Android Bold text opt-out", () => {
  const {
    configureIgnoreBoldTextMainActivity,
  } = require("./plugins/with-android-ignore-bold-text.js");
  const {
    configureDisplayMetricsActivity,
  } = require("./modules/paseo-display-metrics/app.plugin.js");
  const mainActivity = [
    "package sh.paseo",
    "import expo.modules.splashscreen.SplashScreenManager",
    "",
    "import android.os.Build",
    "import android.os.Bundle",
    "",
    "import com.facebook.react.ReactActivity",
    "",
    "class MainActivity : ReactActivity() {",
    "  override fun onCreate(savedInstanceState: Bundle?) {",
    "    super.onCreate(null)",
    "  }",
    "}",
    "",
  ].join("\n");

  it("zeroes fontWeightAdjustment on a sparse Configuration before attaching and is idempotent", () => {
    const configured = configureIgnoreBoldTextMainActivity(mainActivity);
    expect(configured).toMatch(/^import android\.content\.Context$/m);
    expect(configured).toMatch(/^import android\.content\.res\.Configuration$/m);
    expect(configured).toContain("override fun attachBaseContext(newBase: Context)");
    expect(configured).toContain("val override = Configuration()");
    expect(configured).not.toContain("Configuration(configuration)");
    expect(configured).toContain("override.fontWeightAdjustment = 0");
    expect(configured).toContain(
      "super.attachBaseContext(newBase.createConfigurationContext(override))",
    );
    expect(configured.indexOf("attachBaseContext")).toBeLessThan(configured.indexOf("onCreate"));
    expect(configureIgnoreBoldTextMainActivity(configured)).toBe(configured);
  });

  it("composes cleanly with withAndroidDisplayMetrics in both plugin orders", () => {
    const displayFirst = configureIgnoreBoldTextMainActivity(
      configureDisplayMetricsActivity(mainActivity),
    );
    const boldFirst = configureDisplayMetricsActivity(
      configureIgnoreBoldTextMainActivity(mainActivity),
    );

    for (const configured of [displayFirst, boldFirst]) {
      expect(configured).toContain("override fun attachBaseContext(newBase: Context)");
      expect(configured).toContain("val override = Configuration()");
      expect(configured).toContain("override.fontWeightAdjustment = 0");
      expect(configured).toContain("override fun onContentChanged()");
      expect(configured).toContain(
        "override fun onConfigurationChanged(newConfig: android.content.res.Configuration)",
      );
      expect(configured).toContain(
        "sh.paseo.displaymetrics.PaseoDisplayMetrics.syncWithWindow(this)",
      );
      expect(configureIgnoreBoldTextMainActivity(configured)).toBe(configured);
      expect(configureDisplayMetricsActivity(configured)).toBe(configured);
    }
  });

  it("fails the prebuild when the MainActivity template changes shape", () => {
    expect(() => configureIgnoreBoldTextMainActivity("package sh.paseo\n")).toThrow(
      /MainActivity class declaration/,
    );
  });

  it("fails the prebuild rather than duplicate an existing attachBaseContext override", () => {
    const withExistingOverride = mainActivity.replace(
      "override fun onCreate",
      "override fun attachBaseContext(newBase: Context) { super.attachBaseContext(newBase) }\n\n  override fun onCreate",
    );
    expect(() => configureIgnoreBoldTextMainActivity(withExistingOverride)).toThrow(
      /existing attachBaseContext override/,
    );
  });

  it("is registered in the app config", async () => {
    const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["android"] });
    // Expo records function plugins by name.
    expect(exp.plugins).toContain("withAndroidIgnoreBoldText");
  }, 30_000);
});

describe("app icons", () => {
  it("copies the iOS Icon Composer bundle during prebuild", async () => {
    const { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } =
      await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join, resolve } = await import("node:path");
    const prevCwd = process.cwd();
    const root = mkdtempSync(join(tmpdir(), "pilsner-ios-icons-"));
    try {
      symlinkSync(resolve(__dirname, "assets"), join(root, "assets"));
      mkdirSync(join(root, "ios/Pilsner.xcodeproj"), { recursive: true });
      mkdirSync(join(root, "ios/Pilsner"), { recursive: true });
      writeFileSync(join(root, "ios/Pilsner/AppDelegate.swift"), "import Expo\n");
      writeFileSync(join(root, "ios/Pilsner/Pilsner-Bridging-Header.h"), "");
      writeFileSync(join(root, "ios/Podfile"), "");
      writeFileSync(join(root, "ios/Podfile.properties.json"), "{}");

      const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["ios"] });
      expect(exp.ios?.icon).toBe("./assets/images/Pilsner.icon");
      expect(exp.icon).toBe("./assets/images/icon.png");
      exp.mods = { ios: { dangerous: exp.mods.ios.dangerous } };
      process.chdir(root);
      await compileModsAsync(exp, {
        projectRoot: root,
        platforms: ["ios"],
        assertMissingModProviders: false,
      });

      const copiedBundle = join(root, "ios/Pilsner/Pilsner.icon");
      const iconJson = JSON.parse(readFileSync(join(copiedBundle, "icon.json"), "utf8"));
      const layer = iconJson.groups?.[0]?.layers?.[0]?.["image-name"];
      expect(layer).toBe("pilsner-glass.svg");
      type Appearance = {
        appearance?: string;
        value: { "linear-gradient"?: string[] };
      };
      const colors = (part: { "fill-specializations": Appearance[] }) => {
        const stops = part["fill-specializations"].find(
          (fill) => fill.appearance === "dark"
        )?.value["linear-gradient"];
        if (!stops || stops.length !== 2)
          throw new Error("Missing Apple dark icon gradient");
        return stops.map((color) => {
          const rgb = color.split(":")[1].split(",").slice(0, 3).map(Number);
          const [r, g, b] = rgb.map((c) =>
            c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
          );
          return r * 0.2126 + g * 0.7152 + b * 0.0722;
        });
      };
      const darkestInk = Math.min(...colors(iconJson.groups[0].layers[0]));
      const lightestTile = Math.max(...colors(iconJson));
      expect((darkestInk + 0.05) / (lightestTile + 0.05)).toBeGreaterThan(6);
      expect(existsSync(join(copiedBundle, "Assets", layer))).toBe(true);
      expect(existsSync(resolve(__dirname, exp.icon as string))).toBe(true);
    } finally {
      process.chdir(prevCwd);
      rmSync(root, { recursive: true, force: true });
    }
  }, 30_000);

  it("generates Android adaptive foreground, monochrome, and background icon resources during prebuild", async () => {
    const { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } =
      await import("node:fs");
    const { tmpdir } = await import("node:os");
    const { join, resolve } = await import("node:path");
    const prevCwd = process.cwd();
    const root = mkdtempSync(join(tmpdir(), "paseo-android-icons-"));
    try {
      symlinkSync(resolve(__dirname, "assets"), join(root, "assets"));
      mkdirSync(join(root, "android/app/src/main/res/values"), { recursive: true });
      mkdirSync(join(root, "android/app/src/main/java/sh/paseo"), { recursive: true });
      writeFileSync(
        join(root, "android/app/src/main/res/values/colors.xml"),
        "<resources></resources>\n",
      );
      writeFileSync(join(root, "android/app/proguard-rules.pro"), "");
      writeFileSync(
        join(root, "android/app/src/main/java/sh/paseo/MainApplication.kt"),
        "package sh.paseo\nclass MainApplication\n",
      );

      const { exp } = await getPrebuildConfigAsync(__dirname, { platforms: ["android"] });
      exp.mods = {
        android: {
          colors: exp.mods.android.colors,
          dangerous: exp.mods.android.dangerous,
        },
      };
      process.chdir(root);
      await compileModsAsync(exp, {
        projectRoot: root,
        platforms: ["android"],
        assertMissingModProviders: false,
      });

      const resDir = join(root, "android/app/src/main/res");
      const colorsXml = readFileSync(join(resDir, "values/colors.xml"), "utf8");
      expect(colorsXml).toContain('<color name="iconBackground">#F4B41A</color>');

      for (const file of ["ic_launcher.xml", "ic_launcher_round.xml"]) {
        const xml = readFileSync(join(resDir, "mipmap-anydpi-v26", file), "utf8");
        expect(xml).toContain('<background android:drawable="@color/iconBackground"/>');
        expect(xml).toContain('<foreground android:drawable="@mipmap/ic_launcher_foreground"/>');
        expect(xml).toContain('<monochrome android:drawable="@mipmap/ic_launcher_monochrome"/>');
      }

      expect(existsSync(join(resDir, "mipmap-xxxhdpi/ic_launcher_foreground.webp"))).toBe(true);
      expect(existsSync(join(resDir, "mipmap-xxxhdpi/ic_launcher_monochrome.webp"))).toBe(true);
    } finally {
      process.chdir(prevCwd);
      rmSync(root, { recursive: true, force: true });
    }
  }, 30_000);

  it("declares separate any and maskable PWA icons that exist on disk", async () => {
    const { existsSync, readFileSync } = await import("node:fs");
    const { resolve } = await import("node:path");
    const manifest = JSON.parse(readFileSync(resolve(__dirname, "public/manifest.json"), "utf8"));
    const purposes = manifest.icons.map((icon: { purpose: string }) => icon.purpose);
    expect(purposes).toContain("any");
    expect(purposes).toContain("maskable");
    expect(purposes).not.toContain("any maskable");
    for (const icon of manifest.icons) {
      expect(existsSync(resolve(__dirname, "public", icon.src.replace(/^\//, "")))).toBe(true);
    }
  });
});
