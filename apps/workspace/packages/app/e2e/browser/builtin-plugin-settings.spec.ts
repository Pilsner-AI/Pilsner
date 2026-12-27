import { expect, test } from "../support/fixtures";
import { gotoAppShell, openSettings } from "../support/helpers/app";
import { connectNewWorkspaceDaemonClient } from "../support/helpers/new-workspace";
import { getServerId } from "../support/helpers/server-id";
import {
  expectSettingsHeader,
  openHostSection,
  openSettingsHost,
} from "../support/helpers/settings";

test("first-party host settings open and save without a plugin installation", async ({ page }) => {
  const host = getServerId();
  const client = await connectNewWorkspaceDaemonClient({ ownProjects: false });
  const before = (await client.getDaemonConfig()).config;
  try {
    expect(before.pluginsEnabled).toBe(false);
    await gotoAppShell(page);
    await openSettings(page);
    await openSettingsHost(page, host);
    await openHostSection(page, host, "workspaces");
    await expectSettingsHeader(page, "Workspaces");
    await expect(page.getByTestId("metadata-generation-settings")).toBeVisible();
    await expect(page.getByRole("switch", { name: /: Disable$/ })).toHaveCount(0);

    await page.getByTestId("metadata-generation-instructions-row").click();
    await page.getByTestId("metadata-generation-instructions-input").fill("Keep workspace titles brief.");
    await page.getByTestId("metadata-generation-instructions-save").click();
    await expect.poll(async () => (await client.getDaemonConfig()).config.metadataGeneration)
      .toEqual({ ...before.metadataGeneration, instructions: "Keep workspace titles brief." });
    await page.reload();
    await expect(page.getByTestId("metadata-generation-instructions-row"))
      .toContainText("Keep workspace titles brief.");
    expect((await client.getDaemonConfig()).config.pluginsEnabled).toBe(false);
  } finally {
    await client.patchDaemonConfig({
      metadataGeneration: { instructions: before.metadataGeneration.instructions ?? "" },
    }).finally(() => client.close());
  }
});
