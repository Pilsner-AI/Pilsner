const fs = require("node:fs");
const path = require("node:path");
// Modified for Pilsner: native releases follow the product, not the upstream UI package.
const pkg = require("../../package.json");
const withAndroidAsyncStorageSize = require("./plugins/with-android-async-storage-size");
const withAndroidBackupExclusions = require("./plugins/with-android-backup-exclusions");
const withAndroidDisableViewPreallocation = require("./plugins/with-android-disable-view-preallocation");
const withAndroidIgnoreBoldText = require("./plugins/with-android-ignore-bold-text");
const withAndroidOptionalCamera = require("./plugins/with-android-optional-camera");
const withAndroidProfileable = require("./plugins/with-android-profileable");
const withAndroidSplashWindowBackground = require("./plugins/with-android-splash-window-background");
const withAndroidTransparentNavigationBar = require("./plugins/with-android-transparent-navigation-bar");
const withFdroidAutolinking = require("./plugins/with-fdroid-autolinking");
const withPasteInput = require("./plugins/with-paste-input");
const withAndroidScroll = require("./modules/paseo-scroll/app.plugin");
const withAndroidDisplayMetrics = require("./modules/paseo-display-metrics/app.plugin");
const withAndroidSavedState = require("./modules/paseo-saved-state/app.plugin");
const { getNativeReleaseVersion } = require("./native-release-version");
const appVariant = process.env.APP_VARIANT ?? "production";
const isGithubAndroidBuild = process.env.PILSNER_ANDROID_GITHUB_BUILD === "1";
const isFdroidBuild = process.env.PASEO_FDROID_BUILD === "1";
const isWatchdogBuild = process.env.PASEO_WATCHDOG_BUILD === "1";
const isProfileBuild = process.env.PASEO_PROFILE_BUILD === "1";

if (isGithubAndroidBuild && (appVariant !== "production" || isFdroidBuild || isWatchdogBuild || isProfileBuild)) {
  throw new Error("The GitHub Android build requires its own production profile");
}

const buildProfile = isFdroidBuild
  ? {
      androidPermissions: [
        "RECORD_AUDIO",
        "android.permission.RECORD_AUDIO",
        "android.permission.MODIFY_AUDIO_SETTINGS",
      ],
      cameraPlugins: [],
      fdroidPlugins: [withFdroidAutolinking],
      notificationPlugins: [],
    }
  : {
      androidPermissions: [
        "RECORD_AUDIO",
        "android.permission.RECORD_AUDIO",
        "android.permission.MODIFY_AUDIO_SETTINGS",
        "CAMERA",
        "android.permission.CAMERA",
      ],
      cameraPlugins: [
        [
          "expo-camera",
          {
            cameraPermission:
              "Allow $(PRODUCT_NAME) to use your camera to scan pairing QR codes and take photos to attach to drafts.",
          },
        ],
      ],
      fdroidPlugins: [],
      notificationPlugins: [
        [
          "expo-notifications",
          {
            icon: "./assets/images/notification-icon.png",
            color: "#20744A",
          },
        ],
      ],
    };

function resolveSecretFile(params) {
  const fromEnv = process.env[params.envKey];
  if (typeof fromEnv === "string" && fromEnv.trim().length > 0) {
    return fromEnv.trim();
  }

  const fallbackAbsolutePath = path.resolve(__dirname, params.fallbackRelativePath);
  if (fs.existsSync(fallbackAbsolutePath)) {
    return params.fallbackRelativePath;
  }

  return undefined;
}

const variants = {
  production: {
    name: "Pilsner",
    packageId: "app.pilsner.mobile",
    googleServicesFile: resolveSecretFile({
      envKey: "PILSNER_GOOGLE_SERVICES_FILE_PROD",
      fallbackRelativePath: "./.secrets/google-services.prod.json",
    }),
    googleServiceInfoPlist: resolveSecretFile({
      envKey: "PILSNER_GOOGLE_SERVICE_INFO_PLIST_PROD",
      fallbackRelativePath: "./.secrets/GoogleService-Info.prod.plist",
    }),
  },
  development: {
    name: "Pilsner Debug",
    packageId: "app.pilsner.mobile.debug",
    googleServicesFile: resolveSecretFile({
      envKey: "PILSNER_GOOGLE_SERVICES_FILE_DEBUG",
      fallbackRelativePath: "./.secrets/google-services.debug.json",
    }),
    googleServiceInfoPlist: resolveSecretFile({
      envKey: "PILSNER_GOOGLE_SERVICE_INFO_PLIST_DEBUG",
      fallbackRelativePath: "./.secrets/GoogleService-Info.debug.plist",
    }),
  },
};

const variant = variants[appVariant] ?? variants.production;
const androidRevision = process.env.PILSNER_ANDROID_BUILD_REVISION;
if (androidRevision !== undefined &&
    (appVariant !== "production" || isFdroidBuild || isWatchdogBuild || isProfileBuild)) {
  throw new Error("An Android rebuild requires the production Android profile");
}
const nativeReleaseVersion = getNativeReleaseVersion(
  pkg.version,
  process.env.PILSNER_IOS_BUILD_REVISION,
  androidRevision,
);

export default {
  expo: {
    name: isGithubAndroidBuild ? "Pilsner (GitHub)" : variant.name,
    slug: "pilsner",
    version: nativeReleaseVersion.appVersion,
    orientation: "default",
    icon: "./assets/images/icon.png",
    scheme: isGithubAndroidBuild ? "pilsner-github" : "pilsner",
    userInterfaceStyle: "automatic",
    newArchEnabled: true,
    updates: { enabled: false },
    ios: {
      icon: "./assets/images/Pilsner.icon",
      supportsTablet: true,
      // Publisher-operated review hosts retain paired device IDs and submitted messages.
      privacyManifests: {
        NSPrivacyTracking: false,
        NSPrivacyCollectedDataTypes: [
          "NSPrivacyCollectedDataTypeDeviceID",
          "NSPrivacyCollectedDataTypeOtherUserContent",
        ].map((NSPrivacyCollectedDataType) => ({
          NSPrivacyCollectedDataType,
          NSPrivacyCollectedDataTypeLinked: true,
          NSPrivacyCollectedDataTypeTracking: false,
          NSPrivacyCollectedDataTypePurposes: ["NSPrivacyCollectedDataTypePurposeAppFunctionality"],
        })),
      },
      infoPlist: {
        NSLocalNetworkUsageDescription:
          "Connect to the Pilsner host you choose on your local network to view workspaces and control agents.",
        NSMicrophoneUsageDescription:
          "Pilsner streams your voice to your selected host for dictation and voice conversations. The host may send audio to its transcription provider.",
        ITSAppUsesNonExemptEncryption: false,
        // Preserve the existing iOS mode independently of the Android service settings.
        UIBackgroundModes: ["audio"],
      },
      bundleIdentifier: variant.packageId,
      ...(variant.googleServiceInfoPlist
        ? { googleServicesFile: variant.googleServiceInfoPlist }
        : {}),
      buildNumber: nativeReleaseVersion.iosBuildNumber,
    },
    android: {
      adaptiveIcon: {
        backgroundColor: "#F4B41A",
        foregroundImage: "./assets/images/android-icon-foreground.png",
        monochromeImage: "./assets/images/android-icon-monochrome.png",
      },
      predictiveBackGestureEnabled: false,
      softwareKeyboardLayoutMode: "resize",
      allowBackup: false,
      // Allow HTTP connections for local network hosts (required for release builds)
      usesCleartextTraffic: true,
      permissions: buildProfile.androidPermissions,
      package: isGithubAndroidBuild ? "app.pilsner.mobile.github" : variant.packageId,
      versionCode: nativeReleaseVersion.androidVersionCode,
      ...(!isGithubAndroidBuild && variant.googleServicesFile ? { googleServicesFile: variant.googleServicesFile } : {}),
    },
    web: {
      output: "single",
      favicon: "./assets/images/favicon.png",
    },
    autolinking: {
      searchPaths: ["../../node_modules", "./node_modules"],
    },
    plugins: [
      "./modules/paseo-hardware-keyboard/app.plugin",
      "expo-router",
      withPasteInput,
      withAndroidScroll,
      withAndroidDisplayMetrics,
      withAndroidSavedState,
      withAndroidDisableViewPreallocation,
      withAndroidIgnoreBoldText,
      [withAndroidAsyncStorageSize, 64],
      withAndroidBackupExclusions,
      ...buildProfile.cameraPlugins,
      withAndroidOptionalCamera,
      [
        "expo-splash-screen",
        {
          image: "./assets/images/splash-icon.png",
          imageWidth: 200,
          resizeMode: "contain",
          backgroundColor: "#ffffff",
          dark: {
            backgroundColor: "#000000",
          },
        },
      ],
      withAndroidSplashWindowBackground,
      withAndroidTransparentNavigationBar,
      ...buildProfile.notificationPlugins,
      ["expo-audio", { enableBackgroundPlayback: false, enableBackgroundRecording: false }],
      [
        "expo-gradle-jvmargs",
        {
          xmx: "4096m",
          maxMetaspace: "1024m",
        },
      ],
      ...buildProfile.fdroidPlugins,
      ...(isProfileBuild || isWatchdogBuild ? [withAndroidProfileable] : []),
    ],
    experiments: {
      typedRoutes: true,
      reactCompiler: true,
      autolinkingModuleResolution: true,
    },
    extra: {
      fdroidBuild: isFdroidBuild,
      profileBuild: isProfileBuild,
      watchdogBuild: isWatchdogBuild,
      diagnosticRevision: process.env.PASEO_DIAGNOSTIC_REVISION,
      diagnosticBuildTime: process.env.PASEO_DIAGNOSTIC_BUILD_TIME,
      router: {},
    },
  },
};
