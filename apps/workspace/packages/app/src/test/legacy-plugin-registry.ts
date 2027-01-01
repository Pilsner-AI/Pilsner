import { beforeEach, vi } from "vitest";
import { createPluginClientRuntime } from "@/plugins/client-runtime";
import { pluginExecutionApprovals } from "@/plugins/execution-approval";
import { PluginRegistry, pluginRegistry, type PluginCatalogStatus } from "@/plugins/registry";
import appPackage from "../../package.json";

// The inherited API waits for a live catalog. Pilsner has no catalog to wait for.
export class LegacyPluginRegistry extends PluginRegistry {
  private readonly reported = new Set<string>();

  override getCatalogStatus(serverId: string): PluginCatalogStatus {
    return this.reported.has(serverId) ? super.getCatalogStatus(serverId) : "loading";
  }

  override setCatalogStatus(serverId: string, status: PluginCatalogStatus): void {
    this.reported.add(serverId);
    super.setCatalogStatus(serverId, status);
  }

  override removeHost(serverId: string): void {
    this.reported.delete(serverId);
    super.removeHost(serverId);
  }
}

export function setupLegacyPluginRegistry() {
  const fixture = new LegacyPluginRegistry({
    localeSource: { getLocale: () => "en", subscribe: () => () => {} },
    version: appPackage.version,
    createRuntime: createPluginClientRuntime,
    isExecutionApproved: (host, id) => pluginExecutionApprovals.isApproved(host, id),
  });

  // Hooks and panel resolution read the singleton, including inside circular imports.
  // Redirect only reads for each test; all installs and removals use the fixture.
  beforeEach(() => {
    const read = vi.spyOn(pluginRegistry, "getSnapshot").mockImplementation(fixture.getSnapshot);
    const subscribe = vi.spyOn(pluginRegistry, "subscribe").mockImplementation(fixture.subscribe);
    return () => {
      read.mockRestore();
      subscribe.mockRestore();
    };
  });
  return fixture;
}
