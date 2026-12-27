import { mkdirSync } from "node:fs";
import path from "node:path";
import type { Locator, Page, TestInfo } from "@playwright/test";
import { expect, metroTest as test } from "../support/fixtures";
import { startCodexLoopback } from "../support/helpers/codex-loopback";
import { submitMessageWithButton } from "../support/helpers/composer";

const GREETING = "Say hello back.";

async function expandedToolCall(page: Page, label: string, filter?: string): Promise<Locator> {
  const badges = page.getByTestId("tool-call-badge").filter({ hasText: label });
  const badge = (filter ? badges.filter({ hasText: filter }) : badges).last();
  await expect(badge).toBeVisible({ timeout: 30_000 });
  await badge.scrollIntoViewIfNeeded();
  await badge.click();
  return badge;
}

async function captureToolCall(
  page: Page,
  testInfo: TestInfo,
  input: { label: string; artifact: string; expectedText: Array<string | RegExp>; filter?: string },
): Promise<void> {
  const badge = await expandedToolCall(page, input.label, input.filter);
  for (const text of input.expectedText) {
    await expect(badge).toContainText(text);
  }
  const screenshot = testInfo.outputPath(`${input.artifact}.png`);
  await badge.screenshot({ path: screenshot });
  await testInfo.attach(input.artifact, { path: screenshot, contentType: "image/png" });
  await badge.click();
}

test.describe("real Codex Paseo tool-call presentation", () => {
  test.setTimeout(600_000);

  test("renders owned tool inputs and results as readable text", async ({ page }, testInfo) => {
    const fixture = await startCodexLoopback({ tools: { enabled: true } }, false, [
      "create_workspace", "create_agent", "create_schedule", "delete_schedule",
      "create_heartbeat", "delete_heartbeat", "send_agent_prompt", "archive_workspace",
    ]);
    try {
      const { host } = fixture;
      const childWorkspacePath = path.join(host.cwd, "presentation-workspace");
      mkdirSync(childWorkspacePath);
      const agent = await host.client.createAgent({
        provider: "codex", model: "fixture-model", workspaceId: host.workspace.id,
        cwd: host.cwd, title: "Pilsner MCP presentation",
        featureValues: { sandbox_mode: "read-only", approval_policy: "never" },
      });
      await page.addInitScript(() => {
        localStorage.setItem("@pilsner:app-settings", JSON.stringify({ chatDisplay: "full" }));
      });
      await host.openAgent(page, agent.id);
      await submitMessageWithButton(page, "CODEX_FIXTURE_MCP " + JSON.stringify({
        launch: host.cwd, child: childWorkspacePath,
      }));
      const result = page.getByTestId("assistant-message").filter({ hasText: /TOOL_CALL_QA_(DONE|FAILED)/ }).last();
      await expect(result).toBeVisible({ timeout: 60_000 });
      await expect(result).toContainText("TOOL_CALL_QA_DONE", { timeout: 1_000 });
      const agents = fixture.rpc("agent.list", { archived: false });
      expect(agents).toEqual(expect.arrayContaining([
        expect.objectContaining({ title: "Greeting child", workspaceId: host.workspace.id }),
      ]));
      expect(agents.some((candidate: { title: string }) => candidate.title === "Out of scope child")).toBe(false);
      expect(fixture.rpc("workspace.list", { archived: false })).toEqual(expect.arrayContaining([
        expect.objectContaining({ cwd: childWorkspacePath }),
      ]));
      await page.setViewportSize({ width: 1280, height: 1600 });

      await captureToolCall(page, testInfo, {
        label: "Create workspace",
        artifact: "create-workspace-presentation",
        expectedText: ["Details", "Presentation QA workspace", childWorkspacePath, "local"],
      });
      await captureToolCall(page, testInfo, {
        label: "Create agent",
        artifact: "create-agent-prompt-presentation",
        filter: "Greeting child",
        expectedText: ["Prompt", GREETING, "Greeting child", "codex/fixture-model", "Result"],
      });
      await captureToolCall(page, testInfo, {
        label: "Send message",
        artifact: "send-prompt-presentation",
        expectedText: ["Prompt", GREETING, "Agent", "Result"],
      });
      await captureToolCall(page, testInfo, {
        label: "Create schedule",
        artifact: "schedule-presentation",
        expectedText: [
          "Prompt",
          GREETING,
          "0 0 1 1 *",
          "Europe/Berlin",
          "Greeting schedule",
          "Result",
        ],
      });
      await captureToolCall(page, testInfo, {
        label: "Create heartbeat",
        artifact: "heartbeat-presentation",
        expectedText: [
          "Prompt",
          GREETING,
          "0 0 1 1 *",
          "Europe/Berlin",
          "Greeting heartbeat",
          "Result",
        ],
      });
      await captureToolCall(page, testInfo, {
        label: "Archive workspace",
        artifact: "archive-workspace-presentation",
        expectedText: ["Details", "Workspace", "The tool failed"],
      });
    } finally {
      await fixture.close();
    }
  });
});
