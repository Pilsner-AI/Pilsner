import { expect, test } from "../support/fixtures";
import { gotoAppShell } from "../support/helpers/app";
import { getServerId } from "../support/helpers/server-id";
import { connectNewWorkspaceDaemonClient } from "../support/helpers/new-workspace";

test.use({ e2eFreshHost: true });

test("applies the saved content font size to the appearance preview", async ({ page }) => {
  await gotoAppShell(page);
  await page.goto("/settings/appearance");
  const preview = page.getByRole("img", {
    name: "Live preview of content typography, syntax theme, and code font",
  });
  const sample = preview.getByText("Readable content and code preview");
  const contentSize = page.getByRole("textbox", { name: "Content font size" });
  await expect(preview).toBeVisible();
  const before = await sample.evaluate((element) => getComputedStyle(element).fontSize);
  const nextSize = before === "21px" ? 20 : 21;
  await contentSize.fill(String(nextSize));
  await contentSize.press("Tab");
  await expect(sample).toHaveCSS("font-size", `${nextSize}px`);
  await page.reload();
  await expect(sample).toHaveCSS("font-size", `${nextSize}px`);
});

test("saves chat display and normalized terminal scrollback settings across reload", async ({ page }) => {
  await gotoAppShell(page);
  await page.goto("/settings/chat");
  const scrollback = page.getByRole("textbox", { name: "Terminal scrollback lines" });
  const reasoning = page.getByRole("switch", { name: "Always expand reasoning" });
  const display = page.getByRole("button", { name: /^Chat display:/ });
  await expect(scrollback).toBeVisible();
  const initial = await reasoning.getAttribute("aria-checked");
  await reasoning.click();
  await expect(reasoning).toHaveAttribute("aria-checked", initial === "true" ? "false" : "true");
  await display.click();
  await page.getByText("Collapse tool calls", { exact: true }).filter({ visible: true }).click();
  await expect(display).toContainText("Collapse tool calls");
  await scrollback.fill("4321");
  await scrollback.press("Tab");
  await expect(scrollback).toHaveValue("4321");
  await page.reload();
  await expect(scrollback).toHaveValue("4321");
  await expect(reasoning).toHaveAttribute("aria-checked", initial === "true" ? "false" : "true");
  await expect(display).toContainText("Collapse tool calls");
  await scrollback.fill("");
  await scrollback.press("Tab");
  await expect(scrollback).toHaveValue("4321");
});

test("adds and edits a terminal profile, then restores its arguments on reload", async ({ page }) => {
  await gotoAppShell(page);
  await page.goto(`/settings/hosts/${getServerId()}/terminals`);
  await page.getByTestId("terminal-profiles-add-button").click();
  const modal = page.getByTestId("terminal-profile-edit-modal");
  await expect(modal).toBeVisible();
  const name = page.getByTestId("terminal-profile-name-input");
  const command = page.getByTestId("terminal-profile-command-input");
  const args = page.getByTestId("terminal-profile-args-input");
  const save = page.getByTestId("terminal-profile-save-button");
  await name.fill("Offline fixture");
  await command.fill("/bin/false");
  await args.fill('--label "with spaces"');
  await save.click();
  await expect(modal).toBeHidden();
  const list = page.getByTestId("terminal-profiles-card");
  await expect(list.getByText("Offline fixture", { exact: true })).toBeVisible();
  const profile = list.getByTestId(/^terminal-profile-row-/).filter({ hasText: "Offline fixture" });
  await profile.getByTestId(/^terminal-profile-edit-/).click();
  await expect(args).toHaveValue('--label "with spaces"');
  await name.fill("Renamed offline fixture");
  await save.click();
  await expect(list.getByText("Renamed offline fixture", { exact: true })).toBeVisible();
  await page.reload();
  const saved = list.getByTestId(/^terminal-profile-row-/).filter({ hasText: "Renamed offline fixture" });
  await saved.getByTestId(/^terminal-profile-edit-/).click();
  await expect(command).toHaveValue("/bin/false");
  await expect(args).toHaveValue('--label "with spaces"');
  await page.getByTestId("terminal-profile-cancel-button").click();
  await expect(name).toBeHidden();
});

test("saves the Agent Tools switch and keeps individual group choices across reload", async ({ page }) => {
  await gotoAppShell(page);
  await page.goto(`/settings/hosts/${getServerId()}/tools`);
  const expand = page.getByTestId("host-page-tools-row-toggle");
  const master = page.getByTestId("host-page-tools-master-switch");
  const schedules = page.getByTestId("host-page-tool-group-schedules-switch");
  await expect(master).toHaveAttribute("aria-checked", "false");
  await master.click();
  await expect(master).toHaveAttribute("aria-checked", "true");
  await expand.click();
  await expect(schedules).toHaveAttribute("aria-checked", "true");
  await schedules.click();
  await expect(schedules).toHaveAttribute("aria-checked", "false");
  const client = await connectNewWorkspaceDaemonClient({ ownProjects: false });
  try {
    await expect.poll(async () => (await client.getDaemonConfig()).config.tools?.groups?.schedules)
      .toBe(false);
  } finally {
    await client.close();
  }
  await page.reload();
  await expect(master).toHaveAttribute("aria-checked", "true");
  await expand.click();
  await expect(schedules).toHaveAttribute("aria-checked", "false");
  await master.click();
  await expect(master).toHaveAttribute("aria-checked", "false");
  await expect(schedules).toBeDisabled();
  await page.reload();
  await expect(master).toHaveAttribute("aria-checked", "false");
});
