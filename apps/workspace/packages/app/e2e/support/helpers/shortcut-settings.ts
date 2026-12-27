import { expect, type Locator, type Page } from "@playwright/test";
import { gotoAppShell } from "./app";
import { openSettingsSection } from "./settings";

/** Settings → Shortcuts, opened through the sidebar like a user would. */
export async function openShortcutSettings(page: Page): Promise<void> {
  await gotoAppShell(page);
  const menu = page.getByRole("button", { name: "Open menu", exact: true });
  const search = page.getByTestId("sidebar-search");
  await expect(menu.or(search).filter({ visible: true }).first()).toBeVisible({ timeout: 30_000 });
  if (await menu.isVisible()) await menu.click();
  await expect(search).toBeVisible();
  // A hardware keyboard has to be detected before Settings lists shortcuts.
  await page.keyboard.press("Shift");
  await page.getByTestId("sidebar-settings").filter({ visible: true }).first().click();
  await expect(page).toHaveURL(/\/settings(?:\/general)?$/);
  await openSettingsSection(page, "shortcuts");
}

export function shortcutRow(page: Page, action: string): Locator {
  return page
    .getByTestId(/^shortcut-row-/)
    .filter({ has: page.getByText(action, { exact: true }) });
}

export async function startRebinding(page: Page, action: string): Promise<void> {
  await page.getByRole("button", { name: `Actions for ${action}` }).click();
  await page.getByTestId(/^shortcut-bind-/).click();
  await expect(shortcutRow(page, action).getByText("Press shortcut...")).toBeVisible();
}

export async function pressCapturedKeys(page: Page, ...keys: string[]): Promise<void> {
  for (const key of keys) {
    await page.keyboard.press(key);
  }
}

export async function saveRebinding(page: Page, action: string): Promise<void> {
  await shortcutRow(page, action).getByRole("button", { name: "Done" }).click();
}

export async function cancelRebinding(page: Page, action: string): Promise<void> {
  await shortcutRow(page, action).getByRole("button", { name: "Cancel" }).click();
}
