import { expect, test } from "../support/fixtures";
import { clickNewChat } from "../support/helpers/launcher";
import { expectComposerVisible } from "../support/helpers/composer";
import { expectAgentIdle } from "../support/helpers/agent-stream";
import {
  openAttachmentMenu,
  attachFileFromMenu,
  controlFileUploadCompletion,
  expectAttachmentSheetRowsOnTitleRail,
  openGithubPickerFromMenu,
  attachImageFromMenu,
  expectAttachmentPill,
  removeAttachmentPill,
  openImageLightbox,
  closeImageLightbox,
  pressInterruptShortcut,
  blurComposerInput,
  expectComposerDraft,
  expectComposerDisabled,
  expectComposerEditable,
  expectComposerFocused,
  expectComposerNotFocused,
  expectAttachButtonDisabled,
  fillComposerDraft,
  dropFileOnComposer,
  pasteFilesIntoComposer,
  sendDraftToQueue,
  expectQueuedMessageButton,
  startRunningMockAgent,
  stopOwnedMockAgent,
  selectGithubOption,
  expectGithubAttachmentPill,
} from "../support/helpers/composer";
import {
  delayBrowserAgentCreatedStatus,
  openNewWorkspaceComposer,
} from "../support/helpers/new-workspace";
import { gotoAppShell } from "../support/helpers/app";
import {
  waitForSidebarHydration,
  switchWorkspaceViaSidebar,
} from "../support/helpers/workspace-ui";
import { seedWorkspace } from "../support/helpers/seed-client";
import { daemonWsRoutePattern } from "../support/helpers/daemon-port";
import { createWsFrameAssembler, sendWsFrames } from "../support/helpers/ws-frames";
import { getServerId } from "../support/helpers/server-id";
import { openFileExplorer } from "../support/helpers/file-explorer";

const MINIMAL_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

const TEST_IMAGE = { name: "test.png", mimeType: "image/png", buffer: MINIMAL_PNG };
const TEST_JSON = {
  name: "config.json",
  mimeType: "application/json",
  buffer: Buffer.from(JSON.stringify({ composer: "drop" })),
};

test.describe("Composer attachments", () => {
  test("copies the selected draft image to the browser clipboard", async ({ page, withWorkspace }) => {
    const workspace = await withWorkspace({ prefix: "copy-draft-image-" });
    await workspace.navigateTo();
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"], {
      origin: new URL(page.url()).origin,
    });
    await clickNewChat(page);
    await expectComposerVisible(page);
    await attachImageFromMenu(page, TEST_IMAGE);
    await openImageLightbox(page);
    await page.getByTestId("attachment-lightbox-copy").click();
    await expect(page.getByText("Image copied", { exact: true })).toBeVisible();
    expect(await page.evaluate(async () => {
      const [item] = await navigator.clipboard.read();
      const image = await createImageBitmap(await item.getType("image/png"));
      const size = [image.width, image.height];
      image.close();
      return size;
    })).toEqual([1, 1]);
  });

  test("selected file shows a loading attachment until upload is acknowledged", async ({
    page,
    withWorkspace,
  }) => {
    const upload = await controlFileUploadCompletion(page);
    const workspace = await withWorkspace({ prefix: "attach-upload-pending-" });
    await workspace.navigateTo();
    await clickNewChat(page);
    await expectComposerVisible(page);

    upload.hold();
    await attachFileFromMenu(page, TEST_JSON);
    await upload.waitForUpload();

    const pending = page.getByTestId("composer-pending-file-attachment");
    await expect(pending).toContainText(TEST_JSON.name);
    await expect(pending.getByRole("progressbar")).toBeVisible();
    await expect(page.getByTestId("composer-file-attachment-pill")).toHaveCount(0);

    upload.complete();
    await expect(pending).toHaveCount(0);
    await expect(page.getByTestId("composer-file-attachment-pill")).toContainText(TEST_JSON.name);
    await expectComposerEditable(page);
  });

  test("compact Plus menu aligns attachment rows with its sheet title", async ({
    page,
    withWorkspace,
  }) => {
    test.setTimeout(60_000);
    const workspace = await withWorkspace({ prefix: "attach-sheet-rails-" });
    await workspace.navigateTo();
    await clickNewChat(page);
    await expectComposerVisible(page);
    await page.setViewportSize({ width: 390, height: 844 });

    await openAttachmentMenu(page);

    await expectAttachmentSheetRowsOnTitleRail(page);
  });

  test("GitHub combobox does not render until the picker is opened", async ({
    page,
    withWorkspace,
  }) => {
    test.setTimeout(60_000);
    const workspace = await withWorkspace({ prefix: "attach-gh-lazy-" });
    await workspace.navigateTo();
    await clickNewChat(page);
    await expectComposerVisible(page);

    await expect(page.getByTestId("combobox-desktop-container")).not.toBeVisible();

    await openGithubPickerFromMenu(page);

    await expect(page.getByPlaceholder("Search issues and PRs...")).toBeVisible({ timeout: 5_000 });
    await expect(
      page.getByTestId("combobox-empty-text").or(page.getByText("Searching...")),
    ).toBeVisible({ timeout: 10_000 });
  });

  test("attaches an issue and a pull request from the repository picker", async ({
    page,
    withWorkspace,
  }) => {
    const issue = {
      kind: "issue",
      number: 3,
      title: "fix: attachment issue",
      url: "https://github.invalid/fixture/repo/issues/3",
    };
    const pullRequest = {
      kind: "change_request",
      number: 7,
      title: "feat: attachment pull request",
      url: "https://github.invalid/fixture/repo/pull/7",
      baseRefName: "main",
      headRefName: "fixture",
    };
    // Stub only forge search; all workspace and composer traffic uses the local daemon.
    await page.routeWebSocket(daemonWsRoutePattern(), (browser) => {
      const daemon = browser.connectToServer();
      const assemble = createWsFrameAssembler();
      daemon.onMessage((frame) => browser.send(frame));
      browser.onMessage((frame) => {
        const assembled = assemble(frame);
        if (!assembled) return;
        const request = assembled.text ? JSON.parse(assembled.text).message : undefined;
        const legacy = request?.type === "github_search_request";
        if (!legacy && request?.type !== "forge.search.request") {
          sendWsFrames(daemon, assembled.frames);
          return;
        }
        const items = [issue, legacy ? { ...pullRequest, kind: "pr" } : pullRequest].map((item) => ({
          ...item,
          forge: "github",
          projectPath: "fixture/repo",
          state: "open",
          body: null,
          labels: [],
        }));
        browser.send(
          JSON.stringify({
            type: "session",
            message: {
              type: legacy ? "github_search_response" : "forge.search.response",
              payload: { requestId: request.requestId, authState: "authenticated", error: null, items },
            },
          }),
        );
      });
    });
    const workspace = await withWorkspace({ prefix: "attach-forge-picker-" });
    await workspace.navigateTo();
    await clickNewChat(page);
    await expectComposerVisible(page);
    await selectGithubOption(page, "", `issue:${issue.number}`);
    await expectGithubAttachmentPill(page, issue);
    await selectGithubOption(page, "", `change_request:${pullRequest.number}`);
    await expectGithubAttachmentPill(page, pullRequest);
    await expectGithubAttachmentPill(page, issue);
  });

  test.fixme("workspace-review pill suppresses on X-click and reappears after send", async () => {
    // The review attachment is created via InlineReviewEditor in surface.tsx (addComment action).
    // Automating this requires: a workspace with staged changes, navigating to the diff panel,
    // hovering the gutter "+" button, typing a comment, and submitting. A dedicated
    // helpers/review.ts with addInlineReviewComment(page, filePath, lineNumber, comment) is
    // needed before this can be exercised end-to-end.
  });

  test("attaches files from the menu, clipboard, and drag and drop", async ({
    page,
    withWorkspace,
  }) => {
    test.setTimeout(60_000);
    const workspace = await withWorkspace({ prefix: "attach-lightbox-" });
    await workspace.navigateTo();
    await clickNewChat(page);
    await expectComposerVisible(page);

    await test.step("open the available attachment choices", async () => {
      await openAttachmentMenu(page);
      await expect(page.getByTestId("message-input-attachment-menu-item-image")).toBeVisible();
      await expect(page.getByTestId("message-input-attachment-menu-item-github")).toBeVisible();
      await page.keyboard.press("Escape");
    });

    await attachImageFromMenu(page, TEST_IMAGE);
    await expectAttachmentPill(page, "composer-image-attachment-pill");

    await openImageLightbox(page);
    await closeImageLightbox(page);

    await test.step("remove the image and attach a dropped file", async () => {
      await removeAttachmentPill(page, "composer-image-attachment-pill", "Remove image attachment");
      await expect(page.getByTestId("composer-image-attachment-pill")).toHaveCount(0);
      await blurComposerInput(page);
      await expectComposerNotFocused(page);
      await dropFileOnComposer(page, TEST_JSON);
      await expectAttachmentPill(page, "composer-file-attachment-pill");
      await expectComposerFocused(page);
    });

    await test.step("paste a Markdown file into the composer", async () => {
      const file = {
        name: "notes.md",
        mimeType: "text/markdown",
        buffer: Buffer.from("# Clipboard notes"),
      };
      const handled = await pasteFilesIntoComposer(page, [file]);
      await expect(page.getByText(file.name, { exact: true })).toBeVisible();
      await expect(page.getByRole("button", { name: file.name, exact: true })).toBeVisible();
      expect(handled).toBe(true);
      await expectComposerDraft(page, "");
    });

    await test.step("dropping an image focuses the composer", async () => {
      await blurComposerInput(page);
      await expectComposerNotFocused(page);
      await dropFileOnComposer(page, TEST_IMAGE);
      await expectAttachmentPill(page, "composer-image-attachment-pill");
      await expectComposerFocused(page);
    });

    await test.step("paste a file and an image together", async () => {
      await removeAttachmentPill(page, "composer-image-attachment-pill", "Remove image attachment");
      await expect(page.getByTestId("composer-image-attachment-pill")).toHaveCount(0);
      const file = { ...TEST_JSON, name: "clipboard.json" };
      await pasteFilesIntoComposer(page, [file, TEST_IMAGE]);
      await expect(page.getByRole("button", { name: file.name, exact: true })).toBeVisible();
      await expectAttachmentPill(page, "composer-image-attachment-pill");
    });
  });

  test("dropped JSON file renders as a file attachment in New Workspace", async ({ page }) => {
    test.setTimeout(120_000);
    const workspace = await seedWorkspace({ repoPrefix: "attach-drop-new-workspace-" });

    try {
      await gotoAppShell(page);
      await waitForSidebarHydration(page);
      await switchWorkspaceViaSidebar({
        page,
        serverId: getServerId(),
        workspaceId: workspace.workspaceId,
      });

      await openNewWorkspaceComposer(page, {
        projectKey: workspace.projectKey,
        projectDisplayName: workspace.projectDisplayName,
      });

      await blurComposerInput(page);
      await expectComposerNotFocused(page);
      await dropFileOnComposer(page, TEST_JSON);

      await expectAttachmentPill(page, "composer-file-attachment-pill");
      await expectComposerFocused(page);
    } finally {
      await workspace.cleanup();
    }
  });

  test("submitting while agent is running queues the message and clears the draft", async ({
    page,
  }) => {
    test.setTimeout(120_000);
    const agent = await startRunningMockAgent(page, {
      prefix: "attach-queue-",
      model: "one-minute-stream",
      prompt: "Stay running for queue test.",
    });
    try {
      await fillComposerDraft(page, "queued draft text");
      await sendDraftToQueue(page);

      await expectQueuedMessageButton(page);
      await expectComposerDraft(page, "");
    } finally {
      await agent.cleanup();
    }
  });

  test("Escape interrupt cancels the running agent and preserves composer draft", async ({
    page,
  }) => {
    test.setTimeout(120_000);
    const agent = await startRunningMockAgent(page, {
      prefix: "attach-interrupt-",
      model: "one-minute-stream",
      prompt: "Stay running for interrupt test.",
    });
    try {
      await fillComposerDraft(page, "preserve me");
      await pressInterruptShortcut(page);

      await expectAgentIdle(page, 15_000);
      await expectComposerDraft(page, "preserve me");
    } finally {
      await agent.cleanup();
    }
  });

  test("Escape cancels file creation without interrupting the running agent", async ({ page }) => {
    test.setTimeout(120_000);
    // Exercise the UI's local draft cancellation even on hosts that do not
    // advertise file entry operations. Escape should never send a create request.
    await page.routeWebSocket(daemonWsRoutePattern(), (browser) => {
      const daemon = browser.connectToServer();
      const assemble = createWsFrameAssembler();
      daemon.onMessage((frame) => {
        const assembled = assemble(frame);
        if (!assembled) return;
        const envelope = assembled.text ? JSON.parse(assembled.text) : undefined;
        if (
          envelope?.message?.type === "status" &&
          envelope.message.payload?.status === "server_info"
        ) {
          const payload = envelope.message.payload;
          payload.features = { ...payload.features, fsEntryOps: true };
          browser.send(JSON.stringify(envelope));
        } else {
          sendWsFrames(browser, assembled.frames);
        }
      });
    });
    const agent = await startRunningMockAgent(page, {
      prefix: "file-create-escape-",
      model: "one-minute-stream",
      prompt: "Stay running while a file draft is cancelled.",
    });
    try {
      await openFileExplorer(page);
      await page.getByTestId("files-new-file").click();
      const nameInput = page.getByTestId("file-explorer-name-input");
      await expect(nameInput).toBeVisible();

      await nameInput.press("Escape");

      await expect(nameInput).toBeHidden();
      await expect(page.getByRole("button", { name: /stop|cancel/i }).first()).toBeVisible();
    } finally {
      await agent.cleanup();
    }
  });

  test("composer is locked while new workspace agent is being created", async ({ page }) => {
    test.setTimeout(120_000);
    const serverId = getServerId();

    const agentCreatedDelay = await delayBrowserAgentCreatedStatus(page);
    const workspace = await seedWorkspace({ repoPrefix: "attach-lock-" });

    try {
      await gotoAppShell(page);
      await waitForSidebarHydration(page);
      await switchWorkspaceViaSidebar({
        page,
        serverId,
        workspaceId: workspace.workspaceId,
      });

      await openNewWorkspaceComposer(page, {
        projectKey: workspace.projectKey,
        projectDisplayName: workspace.projectDisplayName,
      });
      await fillComposerDraft(page, "lock test prompt");
      const createButton = page
        .getByTestId("message-input-root")
        .getByRole("button", { name: "Create" });
      await expect(createButton).toBeVisible({ timeout: 30_000 });
      await createButton.click();

      await agentCreatedDelay.waitForCreateRequest();
      await agentCreatedDelay.waitForDelayedCreatedStatus();

      await expectComposerDisabled(page);
      await expectAttachButtonDisabled(page);

      agentCreatedDelay.release();

      await expectComposerEditable(page);
    } finally {
      agentCreatedDelay.release();
      try {
        const created = agentCreatedDelay.getCreatedWorkspace();
        if (created && created.id !== workspace.workspaceId) {
          if (created.agentId) await stopOwnedMockAgent(workspace.client, created.agentId);
          const archived = await workspace.client.archiveWorkspace(created.id);
          if (archived.error || !archived.archivedAt) {
            throw new Error(archived.error ?? "Could not archive the workspace created by the composer");
          }
        }
      } finally {
        await workspace.cleanup();
      }
    }
  });
});
