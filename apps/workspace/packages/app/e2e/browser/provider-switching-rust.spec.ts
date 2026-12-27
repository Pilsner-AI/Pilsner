import { expect, test } from "../support/fixtures";
import { drillIntoProvider, openModelPicker, selectModelRow } from "../support/helpers/agent-profiles";
import { expectWorkspaceAgentConfiguration } from "../support/helpers/command-center-agent-controls";
import { expectComposerVisible, submitMessage } from "../support/helpers/composer";
import { openAgentRoute, seedMockAgentWorkspace } from "../support/helpers/mock-agent";
import { syntheticProviderHostConfig } from "../support/helpers/synthetic-provider-host";

test.skip(!process.env.PILSNER_E2E_BINARY, "Requires the Rust host");
test.use({
  e2eDaemonConfig: syntheticProviderHostConfig({
    "switch-fixture": {
      adapter: "mock",
      label: "Switch Fixture",
      models: [{ id: "switch-model", label: "Switch Model", isDefault: true }],
      modes: [{ id: "build", label: "Build" }],
      defaultModel: "switch-model",
      defaultModeId: "build",
    },
  }),
});

test("stages, cancels and commits a switch between configured providers", async ({ page }) => {
  const workspace = await seedMockAgentWorkspace({
    repoPrefix: "rust-provider-switch-",
    title: "Provider switch",
  });
  try {
    await openAgentRoute(page, workspace);
    await expectComposerVisible(page);
    const stageSwitch = async () => {
      await openModelPicker(page);
      const back = page.getByTestId("combobox-desktop-container").getByTestId("sheet-header-back");
      if (await back.isVisible()) await back.click();
      await drillIntoProvider(page, "switch-fixture");
      await selectModelRow(page, { provider: "switch-fixture", modelId: "switch-model" });
      await expect(page.getByTestId("staged-provider-switch-banner")).toContainText("Switch Fixture");
    };
    await stageSwitch();
    await expectWorkspaceAgentConfiguration(workspace, {
      id: workspace.agentId, provider: "mock", model: "e2e-fast-stream", modeId: "load-test",
    });
    await page.getByTestId("cancel-staged-provider-switch").click();
    await expect(page.getByTestId("staged-provider-switch-banner")).toHaveCount(0);

    await stageSwitch();
    await submitMessage(page, "Use the second configured provider.");
    await expect(page.getByTestId("user-message").filter({
      hasText: "Use the second configured provider.",
    })).toBeVisible();
    await expectWorkspaceAgentConfiguration(workspace, {
      id: workspace.agentId, provider: "switch-fixture", model: "switch-model", modeId: "build",
    });
    await expect(page.getByTestId("provider-switch-marker")).toHaveCount(1);
    await page.reload({ waitUntil: "domcontentloaded" });
    await expectComposerVisible(page);
    await expect(page.getByTestId("provider-switch-marker")).toHaveCount(1);
  } finally {
    await workspace.cleanup();
  }
});
