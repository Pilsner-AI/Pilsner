// Modified for Pilsner: check bundled notes and Pilsner support destinations.
import { expect, test, type Page } from "../support/fixtures";
import { gotoAppShell, openSettings } from "../support/helpers/app";
import { openSettingsSection } from "../support/helpers/settings";
import {
  allChangesToggle,
  hideAllChanges,
  openWhatsNew,
  release,
  showAllChanges,
} from "../support/helpers/changelog";
import {
  chooseFromPhoneMore,
  phoneFloatingControls,
  phoneMoreRow,
  phoneMoreSheet,
} from "../support/helpers/phone-sidebar";

const SUPPORT_DESTINATION = /^https:\/\/pilsner\.app\/contact#support$/;
const FEEDBACK_DESTINATION = /^https:\/\/pilsner\.app\/contact#feedback$/;
const DOCS_DESTINATION = /^https:\/\/pilsner\.app\/docs$/;
const PRIVACY_DESTINATION = /^https:\/\/pilsner\.app\/privacy$/;
const CHANGELOG_DESTINATION = /^https:\/\/pilsner\.app\/changelog$/;
// The name and the version are separate cells of a key/value row, so they meet with no space
// between them in the row's text content.
const APP_VERSION = /^Pilsner\s*v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

async function openHelpMenu(page: Page): Promise<void> {
  await page.getByTestId("sidebar-help").click();
  await expect(page.getByTestId("sidebar-help-menu")).toBeVisible();
}

async function expectDiagnosticReport(page: Page): Promise<void> {
  const sheet = page.getByTestId("app-diagnostic-sheet");
  await expect(sheet).toBeVisible();
  await expect(sheet.getByRole("button", { name: "Copy diagnostic" })).toBeEnabled();
  await expect(page.getByText(/App version:/).first()).toBeVisible();
}

async function closeSheet(page: Page, testID: string): Promise<void> {
  const sheet = page.getByTestId(testID);
  await sheet.getByLabel("Close").click();
  await expect(sheet).not.toBeVisible();
}

async function expectExternalPage(
  page: Page,
  actionTestID: string,
  expectedUrl: RegExp,
): Promise<void> {
  await page.context().route("https://pilsner.app/**", (route) => route.fulfill({ body: "" }));
  const popupPromise = page.waitForEvent("popup");
  await page.getByTestId(actionTestID).click();
  const popup = await popupPromise;
  expect(popup.url()).toMatch(expectedUrl);
  await popup.close();
}

test("opens troubleshooting and support destinations", async ({ page }) => {
  await gotoAppShell(page);
  await expect(page.getByTestId("sidebar-help")).toBeVisible();

  await test.step("opens diagnostics and keyboard shortcuts", async () => {
    await openHelpMenu(page);
    await expect(page.getByText("Help", { exact: true })).toBeVisible();
    await expect(page.getByText("Report an issue", { exact: true })).toBeVisible();
    await expect(page.getByText("What's new", { exact: true })).toBeVisible();
    await expect(page.getByTestId("sidebar-help-version")).toHaveText(APP_VERSION);

    await page.getByTestId("sidebar-help-diagnostics").click();
    await expectDiagnosticReport(page);
    await closeSheet(page, "app-diagnostic-sheet");

    await openHelpMenu(page);
    await page.getByTestId("sidebar-help-shortcuts").click();
    await expect(page.getByTestId("keyboard-shortcuts-dialog")).toBeVisible();
    await closeSheet(page, "keyboard-shortcuts-dialog");
  });

  await test.step("opens support pages", async () => {
    await openHelpMenu(page);
    await expectExternalPage(page, "sidebar-help-support", SUPPORT_DESTINATION);

    await openHelpMenu(page);
    await expectExternalPage(page, "sidebar-help-feedback", FEEDBACK_DESTINATION);
  });
});

test("renders the changelog in the app and links the website", async ({ page }) => {
  const externalRequests: string[] = [];
  page.on("request", (request) => {
    if (request.url().startsWith("https:")) externalRequests.push(request.url());
  });
  await gotoAppShell(page);
  const sheet = await openWhatsNew(page);
  const current = release(sheet, "0.2.0-beta.1");
  await expect(current.getByText("December 27, 2026", { exact: true })).toBeVisible();
  await expect(current.getByText("Open a registered Git worktree", { exact: false })).toBeVisible();
  await expect(current.getByText("Security", { exact: true })).toHaveCount(0);
  await showAllChanges(current);
  await expect(current.getByText("Security", { exact: true })).toBeVisible();
  await expect(current.getByText("Limit subfolder diffs", { exact: false })).toBeVisible();
  await hideAllChanges(current);
  await expect(current.getByText("Security", { exact: true })).toHaveCount(0);
  await expect(allChangesToggle(current)).toBeVisible();
  const preview = release(sheet, "0.1.0");
  await expect(preview.getByText("December 25, 2026", { exact: true })).toBeVisible();
  await expect(preview.getByText("Private Linux development preview", { exact: false })).toBeVisible();
  expect(externalRequests).toEqual([]);

  await expectExternalPage(page, "changelog-open-website", CHANGELOG_DESTINATION);
  await closeSheet(page, "changelog-sheet");
});

test("uses the selected language for cached offline release notes", async ({ page }) => {
  await gotoAppShell(page);
  const english = release(await openWhatsNew(page), "0.2.0-beta.1");
  await expect(english.getByText("Open a registered Git worktree", { exact: false })).toBeVisible();
  await closeSheet(page, "changelog-sheet");
  await openSettings(page);
  await openSettingsSection(page, "general");
  await page.getByRole("button", { name: "System", exact: true }).click();
  await page.getByRole("menuitem", { name: "简体中文 - Simplified Chinese", exact: true }).click();
  await expect(page.getByText("语言", { exact: true }).first()).toBeVisible();
  await page.keyboard.press("Escape");
  const chinese = release(await openWhatsNew(page), "0.2.0-beta.1");
  await expect(chinese.getByText("打开已注册的 Git 工作树", { exact: false })).toBeVisible();
  await expect(chinese.getByText("Open a registered Git worktree", { exact: false })).toHaveCount(0);
});

test("searches keyboard shortcuts from the sidebar help menu", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "platform", { get: () => "MacIntel" });
  });
  await gotoAppShell(page);
  await openHelpMenu(page);
  await page.getByTestId("sidebar-help-shortcuts").click();

  const dialog = page.getByTestId("keyboard-shortcuts-dialog");
  const search = page.getByPlaceholder("Search shortcuts");

  await search.fill("command+n");
  await expect(dialog.getByText("New workspace", { exact: true })).toBeVisible();

  await search.fill("interrupt");

  await expect(dialog.getByText("Interrupt agent", { exact: true })).toBeVisible();
  await expect(dialog.getByText("New workspace", { exact: true })).toHaveCount(0);

  await search.fill("no matching shortcut");
  await expect(dialog.getByText("No results found", { exact: true })).toBeVisible();

  await search.fill("");
  await expect(dialog.getByText("New workspace", { exact: true })).toBeVisible();
});

test("keeps diagnostics available from Settings after globalizing the sheet", async ({ page }) => {
  await gotoAppShell(page);
  await openSettings(page);
  await openSettingsSection(page, "about");

  await expectExternalPage(page, "community-links-documentation", DOCS_DESTINATION);
  await expectExternalPage(page, "community-links-support", SUPPORT_DESTINATION);
  await expectExternalPage(page, "community-links-feedback", FEEDBACK_DESTINATION);
  await expectExternalPage(page, "community-links-privacy", PRIVACY_DESTINATION);
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await expectDiagnosticReport(page);
});

test.describe("compact sidebar help", () => {
  test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });

  test("floating controls provide finger-sized targets and accept taps beyond the glyph", async ({
    page,
  }) => {
    await gotoAppShell(page);
    await page.getByRole("button", { name: "Open menu", exact: true }).click();
    await expectFingerSizedFloatingControls(page);
    await tapMoreNearTargetEdge(page);
    await phoneMoreRow(page, "Help and support").click();
    await page.getByTestId("sidebar-help-diagnostics").click();
    await expectDiagnosticReport(page);
  });

  test("offers diagnostics without advertising disabled keyboard shortcuts", async ({ page }) => {
    await gotoAppShell(page);
    await page.getByRole("button", { name: "Open menu", exact: true }).click();

    await chooseFromPhoneMore(page, "Help and support");
    await expect(page.getByTestId("sidebar-help-diagnostics")).toBeVisible();
    await expect(page.getByTestId("sidebar-help-shortcuts")).toHaveCount(0);
    await page.getByTestId("sidebar-help-diagnostics").click();
    await expectDiagnosticReport(page);
  });
});

const MIN_TARGET_SIZE = 44;
// Capsule buttons are 40×40 concentric circles centered inside the 46px interior (with vertical
// hitSlop on native) and meet edge to edge so the whole capsule presses.
const CAPSULE_PITCH = 40;

async function expectFingerSizedFloatingControls(page: Page): Promise<void> {
  const buttons = phoneFloatingControls(page).getByRole("button");
  await expect(buttons).toHaveCount(4);
  // One frame's boxes: the drawer can still be sliding between separate reads.
  const boxes = await buttons.evaluateAll((elements) =>
    elements.map((element) => {
      const { x, width, height } = element.getBoundingClientRect();
      return { name: element.getAttribute("aria-label"), x, width, height };
    }),
  );
  expect(boxes.map((box) => box.name)).toEqual(["Search", "Settings", "More", "New workspace"]);
  const capsule = boxes.slice(0, 3);
  const newWorkspace = boxes[3]!;
  // Layout can report a 40pt/44pt box as 39.99999/43.99999, so compare at a hundredth of a point.
  for (const box of capsule) {
    expect(Math.abs(box.width - CAPSULE_PITCH)).toBeLessThan(0.01);
    expect(Math.abs(box.height - CAPSULE_PITCH)).toBeLessThan(0.01);
  }
  for (const [index, box] of capsule.slice(1).entries()) {
    const previous = capsule[index]!;
    expect(Math.abs(box.x - (previous.x + previous.width))).toBeLessThan(0.01);
  }
  expect(newWorkspace.width).toBeGreaterThanOrEqual(MIN_TARGET_SIZE - 0.01);
  expect(newWorkspace.height).toBeGreaterThanOrEqual(MIN_TARGET_SIZE - 0.01);
}

/**
 * A tap near the bottom edge of More's circle, below its glyph, still opens the sheet. The tap
 * stays off the corners: the button and the capsule are rounded, and a rounded corner takes no taps.
 */
async function tapMoreNearTargetEdge(page: Page): Promise<void> {
  const button = phoneFloatingControls(page).getByRole("button", { name: "More", exact: true });
  await button.tap({ position: { x: CAPSULE_PITCH / 2, y: CAPSULE_PITCH - 3 } });
  await expect(phoneMoreSheet(page)).toBeVisible();
}
