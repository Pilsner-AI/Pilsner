import { expect, metroTest as test } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import {
  plainModel, reasoningModel, replyText, startOpenCodeLoopback,
} from "../support/helpers/opencode-loopback";

test("switching a real OpenCode session clears unsupported thinking", async ({ page }) => {
  test.setTimeout(150_000);
  const fixture = await startOpenCodeLoopback();
  try {
    const agent = await fixture.client.createAgent({
      provider: "opencode", model: reasoningModel, modeId: "build",
      workspaceId: fixture.workspace.id, cwd: fixture.cwd, title: "OpenCode model switch",
    });
    await fixture.openAgent(page, agent.id);
    const thinking = page.getByRole("button", { name: /^Select thinking option/ }).filter({ visible: true });
    await thinking.click({ timeout: 15_000 });
    await page.getByText("Medium", { exact: true }).filter({ visible: true }).click();
    await expect(thinking).toHaveAccessibleName("Select thinking option (Medium)");
    await submitMessageWithButton(page, "Reply to the first fixture turn.");
    await expect(page.getByTestId("assistant-message").last()).toContainText(replyText("reasoning"), { timeout: 30_000 });
    expect((await fixture.client.waitForFinish(agent.id, 30_000)).status).toBe("idle");
    const initial = await fixture.client.fetchAgent({ agentId: agent.id });
    expect(initial?.agent).toMatchObject({ model: reasoningModel, thinkingOptionId: "medium" });

    await page.getByRole("button", { name: /^Select model \(/ }).filter({ visible: true }).click();
    await page.getByRole("button", { name: /^fixture\/plain(?: |$)/ }).filter({ visible: true }).click();
    await expect.poll(async () => (await fixture.client.fetchAgent({ agentId: agent.id }))?.agent.model)
      .toBe(plainModel);
    await expect(thinking).toHaveCount(0);
    await submitMessageWithButton(page, "Reply to the second fixture turn.");
    await expect(page.getByTestId("user-message").last()).toContainText("second fixture turn");
    try {
      await expect.poll(() => fixture.requests, { timeout: 20_000 }).toEqual(
        expect.arrayContaining([expect.objectContaining({ model: "plain", prompts:
          expect.arrayContaining([expect.stringContaining("second fixture turn")]) })]),
      );
    } catch (error) {
      console.log("OpenCode switch state", (await fixture.client.fetchAgent({ agentId: agent.id }))?.agent);
      throw error;
    }
    await expect(page.getByTestId("assistant-message").last()).toContainText(replyText("plain"), { timeout: 30_000 });
    const finished = await fixture.client.waitForFinish(agent.id, 30_000);
    expect(finished.status).toBe("idle");
    expect(finished.final?.lastError).toBeFalsy();
    expect((await fixture.client.fetchAgent({ agentId: agent.id }))?.agent)
      .toMatchObject({ model: plainModel, thinkingOptionId: null });
    expect(fixture.requests).toEqual(expect.arrayContaining([
      expect.objectContaining({ model: "reasoning", prompts: expect.arrayContaining([expect.stringContaining("first fixture turn")]) }),
      expect.objectContaining({ model: "plain", prompts: expect.arrayContaining([
        expect.stringContaining("first fixture turn"), expect.stringContaining("second fixture turn"),
      ]) }),
    ]));
  } finally {
    await fixture.close();
  }
});
