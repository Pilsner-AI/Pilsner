import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { expect, metroTest as test, type Page } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import {
  plainModel, replyText, rewindFileContents, rewindFileName, rewindFilePrompt, startOpenCodeLoopback,
} from "../support/helpers/opencode-loopback";

test("rewinds a real OpenCode conversation and its file changes", async ({ page }) => {
  test.setTimeout(180_000);
  const fixture = await startOpenCodeLoopback();
  try {
    const agent = await fixture.client.createAgent({
      provider: "opencode", model: plainModel, modeId: "build",
      workspaceId: fixture.workspace.id, cwd: fixture.cwd, title: "OpenCode rewind",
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

    await ask("Remove the first isolated OpenCode prompt.");
    await rewindBoth(page, 0, "Remove the first isolated OpenCode prompt.");
    await expect(user).toHaveCount(0, { timeout: 40_000 });
    await expect(assistant).toHaveCount(0);

    const kept = "Keep this isolated OpenCode prompt.";
    await ask(kept);
    await ask(rewindFilePrompt);
    const file = path.join(fixture.cwd, rewindFileName);
    expect(await readFile(file, "utf8")).toBe(rewindFileContents);
    const newerContents = `${rewindFileContents}Manual edit after the turn.\n`;
    await writeFile(file, newerContents);
    await rewindBoth(page, 1, rewindFilePrompt);
    await expect(page.getByText("Checkout differs from the recorded OpenCode snapshot", { exact: true }))
      .toBeVisible({ timeout: 20_000 });
    expect(await readFile(file, "utf8")).toBe(newerContents);
    await expect(user).toHaveCount(2);

    await writeFile(file, rewindFileContents);
    await rewindBoth(page, 1, rewindFilePrompt);
    await expect(user).toHaveCount(1, { timeout: 40_000 });
    await expect(user.first()).toContainText(kept);
    await expect(assistant).toHaveCount(1);
    await expect(readFile(file, "utf8")).rejects.toMatchObject({ code: "ENOENT" });

    const followup = "Continue after the OpenCode rewind.";
    await ask(followup);
    const resumed = fixture.requests.find(({ prompts }) => prompts.at(-1)?.includes(followup));
    expect(resumed?.prompts).toEqual(expect.arrayContaining([expect.stringContaining(kept)]));
    expect(resumed?.prompts).not.toEqual(expect.arrayContaining([expect.stringContaining(rewindFilePrompt)]));
  } finally {
    await fixture.close();
  }
});

test("refuses a native snapshot restore across a nested checkout", async () => {
  test.setTimeout(120_000);
  const fixture = await startOpenCodeLoopback();
  try {
    const agent = await fixture.cli("run", "--workspace", fixture.workspace.id,
      "--provider", "opencode", "--model", plainModel, rewindFilePrompt);
    expect(agent.status).toBe("idle");
    const file = path.join(fixture.cwd, rewindFileName);
    expect(await readFile(file, "utf8")).toBe(rewindFileContents);
    const directory = path.join(fixture.cwd, "nested");
    await mkdir(directory);
    const nested = await fixture.cli("workspace", "create", directory);
    expect(nested.id).not.toEqual(fixture.workspace.id);
    const logs: { kind: string; seq: number }[] = await fixture.cli("logs", agent.id);
    const sequence = logs.find(({ kind }) => kind === "user_message")?.seq;
    expect(sequence).toBeGreaterThan(0);
    const command = ["agent", "rewind", "from", agent.id, String(sequence)];
    await expect(fixture.cli(...command)).rejects.toThrow(/restores both conversation and files/);
    await expect(fixture.cli(...command, "--mode", "both"))
      .rejects.toThrow(/isolated, unchanged checkout/);
    expect(await readFile(file, "utf8")).toBe(rewindFileContents);
    expect(await fixture.cli("agent", "rewind", "status", agent.id)).toMatchObject({ needsReview: false });
    expect((await fixture.cli("agent", "inspect", agent.id)).sessionId).toBe(agent.sessionId);
  } finally {
    await fixture.close();
  }
});

async function rewindBoth(page: Page, index: number, prompt: string) {
  const user = page.getByTestId("user-message").nth(index);
  await user.getByText(prompt, { exact: true }).hover();
  await user.getByTestId("rewind-menu-trigger").click({ timeout: 10_000 });
  await page.getByTestId("rewind-menu-both").click({ timeout: 10_000 });
}
