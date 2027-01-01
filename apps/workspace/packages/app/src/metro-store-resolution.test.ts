import { realpathSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { describe, expect, test } from "vitest";

const require = createRequire(import.meta.url);
const APP_DIR = path.resolve(import.meta.dirname, "..");

interface MetroConfig {
  resolver: {
    sourceExts: string[];
    resolveRequest: (
      context: Record<string, unknown>,
      moduleName: string,
      platform: string | null,
    ) => { type: string; filePath?: string };
  };
}

function createResolutionContext(
  originModulePath: string,
  sourceExts: string[],
  preferNativePlatform: boolean,
  resolverModule: { resolve: (...args: unknown[]) => unknown },
) {
  const fileSystemLookup = (candidatePath: string) => {
    try {
      const stats = statSync(candidatePath);
      if (stats.isFile() || stats.isDirectory()) {
        return {
          exists: true,
          type: stats.isFile() ? "f" : "d",
          realPath: realpathSync(candidatePath),
        };
      }
    } catch {
      // Missing candidate path.
    }
    return { exists: false };
  };

  return {
    allowHaste: false,
    assetExts: new Set(["png", "jpg", "jpeg", "gif", "webp", "svg"]),
    customResolverOptions: {},
    dev: false,
    disableHierarchicalLookup: false,
    doesFileExist: (filePath: string) => fileSystemLookup(filePath).exists,
    extraNodeModules: {},
    fileSystemLookup,
    getPackage: () => null,
    getPackageForModule: () => null,
    mainFields: ["react-native", "browser", "main"],
    nodeModulesPaths: [path.join(APP_DIR, "node_modules")],
    originModulePath,
    preferNativePlatform,
    redirectModulePath: (modulePath: string) => modulePath,
    resolveAsset: () => null,
    resolveHasteModule: () => null,
    resolveHastePackage: () => null,
    resolveRequest: resolverModule.resolve,
    sourceExts,
    unstable_conditionNames: ["require", "react-native"],
    unstable_conditionsByPlatform: {},
    unstable_enablePackageExports: false,
    unstable_incrementalResolution: false,
    unstable_logWarning: () => {},
  };
}

function loadAppMetroConfig(
  webPlatform?: string,
  options: Record<string, string | undefined> = {},
) {
  const environment: Record<string, string | undefined> = {
    PASEO_WEB_PLATFORM: webPlatform,
    ...options,
  };
  const previous = Object.fromEntries(
    Object.keys(environment).map((key) => [key, process.env[key]]),
  );
  function configure(env: Record<string, string | undefined>) {
    for (const [key, value] of Object.entries(env)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }

  configure(environment);
  const configPath = path.join(APP_DIR, "metro.config.cjs");
  delete require.cache[configPath];
  try {
    return {
      config: require(configPath) as MetroConfig,
      resolver: require(
        require.resolve("metro-resolver", { paths: [APP_DIR, path.resolve(APP_DIR, "../..")] }),
      ) as { resolve: (...args: unknown[]) => unknown },
    };
  } finally {
    delete require.cache[configPath];
    configure(previous);
  }
}

describe("Apple Store artwork resolution", () => {
  test.each([
    ["iOS production", "ios", "production", undefined, undefined, true],
    ["Mac App Store", "web", "production", "1", undefined, true],
    ["regular web", "web", "production", undefined, undefined, false],
    ["Android production", "android", "production", undefined, undefined, false],
    ["iOS development", "ios", "development", undefined, undefined, false],
    ["iOS profile", "ios", "production", undefined, "1", false],
  ] as const)(
    "%s uses the correct file and funding marks",
    (_name, platform, variant, store, profile, neutral) => {
      const { config, resolver } = loadAppMetroConfig(undefined, {
        APP_VARIANT: variant,
        PILSNER_STORE_CLIENT: store,
        PASEO_PROFILE_BUILD: profile,
        PASEO_FDROID_BUILD: undefined,
        PASEO_WATCHDOG_BUILD: undefined,
      });
      const cases = [
        ["src/components/file-explorer-pane.tsx", "./material-file-icon",
          "src/components/material-file-icon"],
        ["src/plugins/gallery/plugin-sidebar.tsx", "./funding-button",
          "src/plugins/gallery/funding-button"],
      ] as const;
      for (const [origin, specifier, expected] of cases) {
        const context = createResolutionContext(
          path.join(APP_DIR, origin), config.resolver.sourceExts, platform !== "web", resolver,
        );
        expect(config.resolver.resolveRequest(context, specifier, platform).filePath)
          .toBe(path.join(APP_DIR, expected + (neutral ? ".store.tsx" : ".tsx")));
      }
    },
  );
});
