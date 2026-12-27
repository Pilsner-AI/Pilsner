import { expect, test } from "../support/fixtures";
import { gotoAppShell } from "../support/helpers/app";
import { installDaemonWebSocketGate } from "../support/helpers/daemon-websocket-gate";
import { getServerId } from "../support/helpers/server-id";

for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test.describe(`Settings at ${viewport.width}px`, () => {
    test.use({ viewport });

    test("opens the old Files link, forgets a stale association, and restores the Editor switch", async ({ page }) => {
      await gotoAppShell(page);
      await page.evaluate(() => {
        localStorage.setItem("@pilsner:app-settings", JSON.stringify({
          filePanelAssociations: { "ext:pdf": "plugin:missing/panel" },
        }));
      });

      await page.goto("/settings/files");
      await expect(page).toHaveURL(/\/settings\/chat$/);
      const row = page.getByTestId("file-panel-settings-row-ext:pdf");
      await row.getByRole("button", { name: ".pdf: Not on a connected host" }).click();
      const menu = page.getByTestId("file-panel-settings-menu");
      await expect(menu.getByRole("menuitem", { name: /Source/ })).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(menu).toBeHidden();
      await row.getByRole("button", { name: "Ask again for .pdf" }).click();
      await expect(row).toHaveCount(0);

      const vim = page.getByRole("switch", { name: "Vim keybindings" });
      await expect(vim).not.toBeChecked();
      await vim.click();
      await expect(vim).toBeChecked();
      await page.reload();
      await expect(row).toHaveCount(0);
      await expect(vim).toBeChecked();
      await vim.click();
      await page.reload();
      await expect(vim).not.toBeChecked();
      await expect(page.getByText("Open location", { exact: true })).toHaveCount(0);
    });

    test("does not offer automatic agent recovery on an unsupported Rust host", async ({ page }) => {
      test.skip(!process.env.PILSNER_E2E_BINARY, "Requires the Rust host");
      await installDaemonWebSocketGate(page, { stripFeature: "resumeOnStartupSetting" });
      await gotoAppShell(page);
      await page.goto(`/settings/hosts/${getServerId()}/daemon`);
      await expect(page.getByText("Daemon", { exact: true }).filter({ visible: true }).last()).toBeVisible();
      await expect(page.getByTestId("host-page-restart-recovery-card")).toHaveCount(0);
      await expect(page.getByTestId("host-page-restart-recovery-switch")).toHaveCount(0);
    });
  });
}
