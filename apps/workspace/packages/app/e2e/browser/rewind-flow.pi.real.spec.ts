import { readFile } from "node:fs/promises";
import path from "node:path";
import { expect, metroTest as test, type Page } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import {
  plainModel, replyText, rewindFileContents, rewindFileName, rewindFilePrompt, startPiLoopback,
} from "../support/helpers/opencode-loopback";

test("rewinds a real Pi conversation and preserves its file writes", async ({ page }) => {
  test.setTimeout(150_000);
  const fixture = await startPiLoopback();
  try {
    const agent = await fixture.client.createAgent({
      provider: "pi", model: plainModel,
      workspaceId: fixture.workspace.id, cwd: fixture.cwd, title: "Pi rewind",
    });
    await fixture.openAgent(page, agent.id);
    const user = page.getByTestId("user-message");
    const assistant = page.getByTestId("assistant-message");
    const ask = async (text: string) => {
      await submitMessageWithButton(page, text);
      await expect(user.last()).toContainText(text);
      const finished = await fixture.client.waitForFinish(agent.id, 30_000);
      expect(finished.status).toBe("idle");
      expect(finished.final?.lastError).toBeFalsy();
      await expect(assistant.last()).toContainText(replyText("plain"));
    };

    const first = "Discard the first Pi prompt.";
    await ask(first);
    await rewindConversation(page, 0, first);
    await expect(user).toHaveCount(0, { timeout: 25_000 });
    await expect(assistant).toHaveCount(0);

    const retained = "Keep this isolated Pi prompt.";
    await ask(retained);
    await ask(rewindFilePrompt);
    const file = path.join(fixture.cwd, rewindFileName);
    expect(await readFile(file, "utf8")).toBe(rewindFileContents);
    await rewindConversation(page, 1, rewindFilePrompt);
    await expect(user).toHaveCount(1, { timeout: 25_000 });
    await expect(user.first()).toContainText(retained);
    await expect(assistant).toHaveCount(1);
    expect(await readFile(file, "utf8")).toBe(rewindFileContents);

    const followup = "Continue from the rewound Pi branch.";
    await ask(followup);
    const resumed = fixture.requests.find(({ prompts }) => prompts.at(-1)?.includes(followup));
    expect(resumed?.prompts).toEqual(expect.arrayContaining([expect.stringContaining(retained)]));
    expect(resumed?.prompts).not.toEqual(expect.arrayContaining([expect.stringContaining(rewindFilePrompt)]));
    expect(resumed?.prompts).not.toEqual(expect.arrayContaining([expect.stringContaining(first)]));
  } finally {
    await fixture.close();
  }
});

async function rewindConversation(page: Page, index: number, prompt: string) {
  const user = page.getByTestId("user-message").nth(index);
  await user.getByText(prompt, { exact: true }).hover();
  await user.getByTestId("rewind-menu-trigger").click({ timeout: 10_000 });
  await expect(page.getByTestId("rewind-menu-files")).toHaveCount(0);
  await expect(page.getByTestId("rewind-menu-both")).toHaveCount(0);
  await page.getByTestId("rewind-menu-conversation").click({ timeout: 10_000 });
}
