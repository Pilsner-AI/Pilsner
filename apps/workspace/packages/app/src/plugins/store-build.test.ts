import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";
import { runPluginClientBundle } from "./evaluate.store";
import { PluginExecutionApprovals } from "./execution-approval/store";
import { listingFirstImage, listingImages } from "./gallery/listing";
import { buildLegacyPluginSurfaceRedirectRoute, parsePluginSurfaceRoute } from "./routes";
import type { PluginListing } from "@getpaseo/protocol/plugin-registry";

vi.mock("./client-execution", () => ({clientPluginExecutionAvailable: false}));

function metroResolver(env: Record<string, string>) {
  const app = fileURLToPath(new URL("../../", import.meta.url));
  const src = path.join(app, "src");
  const module = {exports: {}};
  const resolve = (context: {originModulePath: string; sourceExts: string[]}, name: string) => {
    if (context.sourceExts.every((ext) => ext.includes("."))) throw new Error("No overlay");
    const target = name.startsWith("@/")
      ? path.join(src, name.slice(2))
      : path.resolve(path.dirname(context.originModulePath), name);
    return {type: "sourceFile", filePath: path.extname(target) ? target : target + ".ts"};
  };
  const load = Object.assign((name: string) => {
    if (name === "path") return path;
    if (name === "metro-resolver") return {resolve};
    if (name === "expo/metro-config") {
      return {getDefaultConfig: () => ({resolver: {assetExts: []}, transformer: {}})};
    }
    throw new Error("Unexpected dependency: " + name);
  }, {resolve: (name: string) => path.join(app, "node_modules", name, "index.js")});
  runInNewContext(readFileSync(path.join(app, "metro.config.cjs"), "utf8"), {
    __dirname: app, module, require: load, process: {env},
  });
  const config = module.exports as {
    resolver: {resolveRequest(context: object, name: string, platform: string): {filePath: string}};
  };
  const originModulePath = path.join(src, "plugins/registry.ts");
  return (name: string, platform: string) =>
    path.basename(config.resolver.resolveRequest({originModulePath, sourceExts: ["ts", "tsx"]}, name, platform).filePath);
}

describe("Apple Store plugin boundary", () => {
  it.each([
    ["iOS production", "ios", {}, true],
    ["iOS development", "ios", {APP_VARIANT: "development"}, false],
    ["iOS profiling", "ios", {PASEO_PROFILE_BUILD: "1"}, false],
    ["Android production", "android", {}, false],
    ["Mac Store web", "web", {PILSNER_STORE_CLIENT: "1"}, true],
    ["normal Electron web", "web", {PASEO_WEB_PLATFORM: "desktop"}, false],
    ["normal browser web", "web", {}, false],
  ] as const)("resolves the evaluator and policy for %s", (_name, platform, env, store) => {
    const resolve = metroResolver(env);
    const suffix = store ? ".store.ts" : ".ts";
    expect(resolve("./evaluate", platform)).toBe("evaluate" + suffix);
    expect(resolve("@/plugins/evaluate.ts", platform)).toBe("evaluate" + suffix);
    expect(resolve("./client-execution", platform)).toBe("client-execution" + suffix);
    if (store) {
      expect(() => resolve("./uncaught-errors", platform)).toThrow("cannot be bundled");
    } else {
      expect(resolve("./uncaught-errors", platform)).toBe("uncaught-errors.ts");
    }
  });

  it("cannot approve, queue, or evaluate client scripts even with approval bypass", async () => {
    const approvals = new PluginExecutionApprovals({
      getItem: async () => null,
      setItem: async () => undefined,
      removeItem: async () => undefined,
    });
    await approvals.load();
    await approvals.setBypassEnabled(true);
    approvals.setDecision("host", "plugin", "approved");
    approvals.reconcileHostPlugins("host", ["plugin"]);
    expect(approvals.getQueueState().current).toBeNull();
    expect(approvals.getEffectiveDecision("host", "plugin")).toBeNull();
    expect(approvals.isApproved("host", "plugin")).toBe(false);
    expect(() => runPluginClientBundle()).toThrow("unavailable in this build");
  });

  it("omits listing media without breaking existing plugin route links", () => {
    const listing = {media: ["https://example.invalid/image.png"]} as PluginListing;
    expect(listingImages(listing, "en")).toEqual([]);
    expect(listingFirstImage(listing, "en")).toBeUndefined();
    const route = buildLegacyPluginSurfaceRedirectRoute("host", "plugin", "panel");
    expect(parsePluginSurfaceRoute(route)).toEqual({
      serverId: "host", pluginId: "plugin", identity: {kind: "sidebar", id: "panel"},
    });
  });
});
