const { getDefaultConfig } = require("expo/metro-config");
const { resolve } = require("metro-resolver");
const path = require("path");

const projectRoot = __dirname;
const appNodeModulesRoot = path.resolve(projectRoot, "node_modules");
const appSrcRoot = path.resolve(projectRoot, "src");
const isWatchdogBuild = process.env.PASEO_WATCHDOG_BUILD === "1";
const isFdroidBuild = process.env.PASEO_FDROID_BUILD === "1";
// Apple and Google production clients, plus the explicit Mac App Store export.
const nativeStoreIdentity =
  (process.env.APP_VARIANT ?? "production") === "production" &&
  !isFdroidBuild && !isWatchdogBuild && process.env.PASEO_PROFILE_BUILD !== "1";
const webStoreIdentity = process.env.PILSNER_STORE_CLIENT === "1";
const appleStoreModules = new Map([
  [path.join(appSrcRoot, "plugins/evaluate.ts"), "plugins/evaluate.store.ts"],
  [path.join(appSrcRoot, "plugins/client-execution.ts"), "plugins/client-execution.store.ts"],
  // Avoid redistributing unverified platform marks in Apple Store builds.
  [path.join(appSrcRoot, "components/material-file-icon.tsx"), "components/material-file-icon.store.tsx"],
  [path.join(appSrcRoot, "plugins/gallery/funding-button.tsx"), "plugins/gallery/funding-button.store.tsx"],
]);
const storeIdentityModules = new Map([
  // Store clients connect to a managed host and cannot launch a local console.
  ["@/screens/settings/enterprise-setup", "screens/settings/enterprise-setup.store.tsx"],
  // The client also has a legacy usage-report fallback outside the provider atlas.
  ["./legacy-usage-icons.js", "assets/legacy-usage-icons.store.ts"],
  ["@/components/provider-icons", "components/provider-icons.store.tsx"],
  ["@/assets/acp-provider-icons", "assets/acp-provider-icons.store.ts"],
  ["@/components/remote-avatar-source", "components/remote-avatar-source.store.ts"],
  ["@/components/markdown/remote-images", "components/markdown/remote-images.store.ts"],
  ["@/components/icons/apple-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/codeberg-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/editor-target-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/forgejo-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/gitea-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/github-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/gitlab-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/google-play-icon", "components/icons/connection-glyphs.store.tsx"],
  ["@/components/icons/tailscale-icon", "components/icons/connection-glyphs.store.tsx"],
]);
const isWebProfilingBuild = process.env.PASEO_WEB_PROFILING === "1";
const fdroidModuleOverrides = {
  "expo-camera": path.resolve(appSrcRoot, "fdroid/expo-camera.tsx"),
  "expo-notifications": path.resolve(appSrcRoot, "fdroid/expo-notifications.ts"),
};
const customWebPlatform = (process.env.PASEO_WEB_PLATFORM ?? "")
  .trim()
  .replace(/^\./, "")
  .toLowerCase();

const config = getDefaultConfig(projectRoot);
if (!config.resolver.assetExts.includes("woff2")) {
  config.resolver.assetExts.push("woff2");
}
// The suffix invalidates transform caches written before inline requires.
config.cacheVersion = `${isWatchdogBuild ? "watchdog" : "standard"}-inline-requires-${nativeStoreIdentity}-${webStoreIdentity}`;

if (isWebProfilingBuild) {
  config.transformer.minifierConfig = {
    ...config.transformer.minifierConfig,
    keep_classnames: true,
    keep_fnames: true,
    mangle: {
      ...(typeof config.transformer.minifierConfig?.mangle === "object"
        ? config.transformer.minifierConfig.mangle
        : {}),
      keep_classnames: true,
      keep_fnames: true,
    },
  };
}

// Inline requires: a named, default or namespace import becomes a `require` at each use, so a
// module evaluates when the code that uses it first runs, not when the bundle loads. Cold start
// then evaluates what the first screen renders instead of the whole app. A bare `import "x"`
// stays eager and in source order; `index.ts` lists the startup side effects that way. A
// module whose only purpose is an import-time side effect stops running once nothing
// references it: start that work explicitly from `index.ts`.
const getDefaultTransformOptions = config.transformer.getTransformOptions;
config.transformer.getTransformOptions = async (...args) => {
  const options = await getDefaultTransformOptions(...args);
  return {
    ...options,
    transform: { ...options.transform, inlineRequires: true },
  };
};
const defaultResolveRequest = config.resolver.resolveRequest ?? resolve;

// Keep app exports deterministic across dev machines and CI. Metro's Watchman
// crawler behavior depends on the host Watchman build/capabilities, while the
// node crawler is the path used when Watchman is absent.
config.resolver.useWatchman = false;

const escapedAppSrcRoot = appSrcRoot
  .split(path.sep)
  .map((segment) => segment.replace(/[|\\{}()[\]^$+*?.]/g, "\\$&"))
  .join("[\\\\/]");
const pathSeparatorPattern = "[\\\\/]";

config.resolver.extraNodeModules = {
  ...config.resolver.extraNodeModules,
  react: path.join(appNodeModulesRoot, "react"),
  "react-dom": path.join(appNodeModulesRoot, "react-dom"),
  "react/jsx-runtime": path.join(appNodeModulesRoot, "react/jsx-runtime"),
  "react/jsx-dev-runtime": path.join(appNodeModulesRoot, "react/jsx-dev-runtime"),
};
config.resolver.blockList = new RegExp(
  `(^${escapedAppSrcRoot}${pathSeparatorPattern}.*\\.(test|spec)\\.(ts|tsx)$|${pathSeparatorPattern}__tests__${pathSeparatorPattern}.*)$`,
);

function isLocalModuleImport(moduleName) {
  return (
    moduleName.startsWith("./") ||
    moduleName.startsWith("../") ||
    moduleName.startsWith("@/") ||
    path.isAbsolute(moduleName)
  );
}

function resolveWithCustomWebOverlay(context, moduleName, platform) {
  const shouldResolveCustomWebVariant =
    platform === "web" &&
    customWebPlatform.length > 0 &&
    customWebPlatform !== "web" &&
    isLocalModuleImport(moduleName);

  if (shouldResolveCustomWebVariant) {
    const overlayContext = {
      ...context,
      // Resolve only "<custom-platform>.<ext>" variants in overlay mode.
      sourceExts: context.sourceExts.map((ext) => `${customWebPlatform}.${ext}`),
      preferNativePlatform: false,
    };

    try {
      return defaultResolveRequest(overlayContext, moduleName, null);
    } catch {
      // Ignore overlay misses and continue with normal web resolution.
    }
  }

  return defaultResolveRequest(context, moduleName, platform);
}

// CodeMirror extensions use class identity. Resolve ESM and CommonJS callers
// to one copy so Vim and the source editor cannot load different classes.
const webSingletons = Object.fromEntries(
  ["@codemirror/state", "@codemirror/view", "@codemirror/language"].map((name) => [
    name,
    path.join(path.dirname(require.resolve(name)), "index.js"),
  ]),
);
// Sortable hooks and DndContext must use the same context instance.
webSingletons["@dnd-kit/core"] = path.join(
  path.dirname(require.resolve("@dnd-kit/core")), "core.esm.js",
);

config.resolver.resolveRequest = (context, moduleName, platform) => {
  const storeModule = storeIdentityModules.get(moduleName);
  if (storeModule && ((platform === "web" && webStoreIdentity) ||
      ((platform === "android" || platform === "ios") && nativeStoreIdentity))) {
    return defaultResolveRequest(context, path.join(appSrcRoot, storeModule), platform);
  }
  if (platform === "web" && Object.hasOwn(webSingletons, moduleName)) {
    return defaultResolveRequest(context, webSingletons[moduleName], platform);
  }
  if (
    isWatchdogBuild &&
    platform === "android" &&
    /[/\\]Renderer[/\\]shims[/\\]/.test(context.originModulePath) &&
    /implementations\/(ReactFabric|ReactNativeRenderer)-prod$/.test(moduleName)
  ) {
    return defaultResolveRequest(context, moduleName.replace(/-prod$/, "-profiling"), platform);
  }
  if (isWebProfilingBuild && platform === "web" && moduleName === "react-dom/client") {
    return defaultResolveRequest(context, "react-dom/profiling", platform);
  }
  if (isFdroidBuild && platform === "android" && fdroidModuleOverrides[moduleName]) {
    return resolveWithCustomWebOverlay(context, fdroidModuleOverrides[moduleName], platform);
  }

  const resolved = resolveWithCustomWebOverlay(context, moduleName, platform);
  const appleStoreClient = (platform === "ios" && nativeStoreIdentity) ||
    (platform === "web" && webStoreIdentity);
  if (appleStoreClient && resolved.type === "sourceFile") {
    const file = path.normalize(resolved.filePath);
    if (file === path.join(appSrcRoot, "plugins/uncaught-errors.ts")) {
      throw new Error("Host plugin script evaluation cannot be bundled into an Apple Store client.");
    }
    const substitute = appleStoreModules.get(file);
    if (substitute) {
      return defaultResolveRequest(context, path.join(appSrcRoot, substitute), platform);
    }
  }
  return resolved;
};

if (process.env.PASEO_SERVE_SIM_PREVIEW === "1") {
  const { simMiddleware } = require("serve-sim/middleware");
  const originalEnhanceMiddleware = config.server?.enhanceMiddleware;
  config.server = config.server ?? {};
  config.server.enhanceMiddleware = (metroMiddleware, server) => {
    const middleware = originalEnhanceMiddleware
      ? originalEnhanceMiddleware(metroMiddleware, server)
      : metroMiddleware;
    const serveSimulator = simMiddleware({
      basePath: "/.sim",
      device: process.env.PASEO_SERVE_SIM_DEVICE_UDID,
    });
    return (req, res, next) => {
      serveSimulator(req, res, (error) => {
        if (error) {
          if (next) {
            next(error);
            return;
          }
          throw error;
        }
        middleware(req, res, next);
      });
    };
  };
}

module.exports = config;
