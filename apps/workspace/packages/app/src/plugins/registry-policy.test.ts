import { expect, it } from "vitest";
import { pluginExecutionApprovals } from "./execution-approval";
import { pluginRegistry } from "./registry";

it("keeps the Pilsner catalog ready and refuses even a locally approved compatible bundle", () => {
  const host = "pilsner-policy-test";
  const entry = {
    id: "approved-fixture",
    requirements: { app: "*" },
    clientBundle: `(function() {
      globalThis.__pilsnerPolicyProbe = true;
      return { default: () => () => {} };
    })`,
  };
  try {
    expect(pluginRegistry.getCatalogStatus(host)).toBe("ready");
    expect(pluginRegistry.isCompatible(entry)).toBe(true);
    pluginExecutionApprovals.setDecision(host, entry.id, "approved");
    expect(pluginExecutionApprovals.isApproved(host, entry.id)).toBe(true);

    pluginRegistry.installCatalog(host, [entry], { audio: { play: async () => 0 } });

    expect(Reflect.has(globalThis, "__pilsnerPolicyProbe")).toBe(false);
    expect(pluginRegistry.getEvaluationError(host, entry.id)).toBeUndefined();
    expect(pluginRegistry.getSnapshot().some((plugin) => plugin.serverId === host)).toBe(false);
  } finally {
    pluginRegistry.removeHost(host);
    pluginExecutionApprovals.clearHost(host);
    Reflect.deleteProperty(globalThis, "__pilsnerPolicyProbe");
  }
});
