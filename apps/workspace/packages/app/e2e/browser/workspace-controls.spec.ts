import { writeFile } from "node:fs/promises";
import path from "node:path";
import { expect, test } from "../support/fixtures";

test("workspace actions and file-tab actions share the visible Explorer", async ({ page, context, withWorkspace }) => {
  await page.setViewportSize({ width: 1600, height: 1000 });
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const workspace = await withWorkspace({ prefix: "workspace-controls-" });
  const file = "controls.txt";
  await writeFile(path.join(workspace.repoPath, file), "Fixture control text\n", "utf8");
  await workspace.navigateTo();
  const actions = page.getByRole("button", { name: "Workspace actions", exact: true });
  await actions.click();
  await page.getByTestId("workspace-header-copy-path").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(workspace.repoPath);

  const dock = page.getByTestId("workspace-explorer-sidebar");
  await page.getByRole("button", { name: "Open Explorer sidebar", exact: true }).click();
  await expect(dock).toBeVisible();
  await dock.getByRole("button", { name: "Browse workspace files", exact: true }).click();
  const fileRow = dock.getByTestId(/^file-explorer-row-\d+$/).filter({ hasText: file });
  await fileRow.click();
  const tab = page.getByTestId("workspace-tab-file_" + file).filter({ visible: true });
  await expect(tab).toBeVisible();
  await expect(page.getByTestId("file-source-editor")).toBeVisible();

  await tab.click({ button: "right" });
  const reveal = page.getByRole("menuitem", { name: "Reveal in Files", exact: true });
  await expect(reveal).toBeVisible();
  await reveal.click();
  await expect(fileRow).toHaveAttribute("aria-selected", "true");

  const handle = page.getByTestId("workspace-explorer-sidebar-resize-handle").getByRole("separator");
  await expect(handle).toBeVisible();
  const start = (await dock.boundingBox())!.width;
  const grip = (await handle.boundingBox())!;
  await page.mouse.move(grip.x + grip.width / 2, grip.y + 100);
  await page.mouse.down();
  await page.mouse.move(grip.x - 70, grip.y + 100, { steps: 12 });
  await page.mouse.up();
  await expect.poll(async () => (await dock.boundingBox())!.width).toBeGreaterThan(start + 40);
  const end = (await dock.boundingBox())!.width;
  await page.reload();
  await expect(dock).toBeVisible();
  await expect.poll(async () => (await dock.boundingBox())!.width).toBeCloseTo(end, 0);
  await page.getByRole("button", { name: "Close Explorer sidebar", exact: true }).click();
  await expect(dock).toBeHidden();
  await expect(tab).toBeVisible();
});
