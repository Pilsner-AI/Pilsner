import type { Locator } from "@playwright/test";
import { expect, metroTest, type Page } from "../support/fixtures";
import {
  expectCompletedTaskActivity,
  expectTaskListEntries,
  openCompletedTaskList,
} from "../support/helpers/task-list";
import { submitMessageWithButton } from "../support/helpers/composer";
import { waitForSettledPosition } from "../support/helpers/sheet-layout";
import { gotoAppShell } from "../support/helpers/app";
import { waitForPermissionPrompt } from "../support/helpers/permissions";
import { startClaudeLoopback } from "../support/helpers/claude-loopback";
import { startCodexLoopback } from "../support/helpers/codex-loopback";
import { plainModel, startOpenCodeLoopback } from "../support/helpers/opencode-loopback";

for (const provider of ["claude"] as const) {
  metroTest(`${provider} shows native task progress above the composer`, async ({ page }, testInfo) => {
    metroTest.setTimeout(100_000);
    const fixture = await startClaudeLoopback();
    try {
      const agent = await fixture.client.createAgent({
        provider, workspaceId: fixture.workspace.id, cwd: fixture.cwd,
        model: "haiku",
      });
      await fixture.openAgent(page, agent.id);
      await submitMessageWithButton(page,
        "Use TaskCreate to create exactly two tasks named Claude inventory alpha and Claude inventory beta. Use TaskUpdate to mark each in_progress and then completed. Do not use subagents, shell commands, or edit files. Finish with TASKS_COMPLETE.");
      const label = { claude: "Claude", codex: "Codex", opencode: "OpenCode" }[provider];
      const items = [label + " inventory alpha", label + " inventory beta"];
      await openCompletedTaskList(page, items.length);
      await expectTaskListEntries(page, items);
      await expectCompletedTaskActivity(page, items);
      await expect(page.getByText("TaskUpdate", { exact: true })).toHaveCount(0);
      await expect(page.getByTestId("timeline-plan-card")).toHaveCount(0);
      await expectAssistantReply(page, "TASKS_COMPLETE");
      await page.screenshot({ path: testInfo.outputPath(`${provider}-composer-tasks.png`) });
    } finally {
      await fixture.close();
    }
  });
}

metroTest("Codex genuine Plan mode keeps the existing plan card", async ({ page }, testInfo) => {
  metroTest.setTimeout(180_000);
  const fixture = await startCodexLoopback({}, true);
  try {
    const model = "gpt-5.6-sol";
    await fixture.host.client.refreshProvidersSnapshot({ cwd: fixture.host.cwd, providers: ["codex"] });
    await expect.poll(() => {
      const catalog = fixture.rpc("provider.list", { cwd: fixture.host.cwd });
      const provider = catalog.providers.find((entry: { provider: string }) => entry.provider === "codex");
      return provider?.models.find((entry: { id: string }) => entry.id === model)?.nativeOptions?.plan_mode ?? false;
    }, { timeout: 45_000 }).toBe(true);
    const agent = fixture.rpc("agent.create", {
      provider: "codex", model, workspaceId: fixture.host.workspace.id,
      cwd: fixture.host.cwd, title: "Codex plan boundary", featureValues: { plan_mode: true },
    });
    await fixture.host.openAgent(page, agent.id);
    await submitMessageWithButton(page, "CODEX_FIXTURE_PLAN_BOUNDARY: Propose a plan without implementing it.");
    const planCard = page.getByTestId("permission-plan-card");
    await expect(planCard).toContainText("Inspect genuine plan boundary", { timeout: 90_000 });
    await expect(planCard).toBeVisible();
    await expect(page.getByTestId("timeline-plan-card")).toHaveCount(0);
    const screenshot = testInfo.outputPath("codex-genuine-plan.png");
    await page.screenshot({ path: screenshot });
    await testInfo.attach("Codex genuine plan", { path: screenshot, contentType: "image/png" });
  } finally {
    await fixture.close();
  }
});

async function openBackgroundInventory(
  page: Page,
  options: { compact: boolean; count: number; timeout: number },
): Promise<Locator> {
  const pill = page.getByRole("button", {
    name: options.count === 1 ? "1 background task" : `${options.count} background tasks`,
  });
  await expect(pill).toBeVisible({ timeout: options.timeout });
  await pill.click();
  const panel = page.getByTestId(
    options.compact ? "background-work-panel-content" : "background-work-panel",
  );
  if (options.compact) await waitForSettledPosition(panel);
  return panel;
}

async function openBackgroundWork(page: Page, compact: boolean): Promise<void> {
  const panel = await openBackgroundInventory(page, { compact, count: 1, timeout: 30_000 });
  await expect(panel).toContainText(/sleep 120/);
}

async function expectBackgroundItems(
  panel: Locator,
  selected: string,
  sibling: string,
): Promise<void> {
  await expect(panel).toContainText(selected);
  await expect(panel).toContainText(sibling);
}

async function stopBackgroundItem(panel: Locator, selected: string): Promise<void> {
  const escaped = selected.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  await panel.getByRole("button", { name: new RegExp(`Stop .*${escaped}`) }).click();
}

async function expectStoppedItemAndSibling(
  panel: Locator,
  selected: string,
  sibling: string,
): Promise<void> {
  await expect(panel).not.toContainText(selected, { timeout: 40_000 });
  await expect(panel).toContainText(sibling);
}

async function closeBackgroundWork(page: Page, compact: boolean): Promise<void> {
  const panel = page.getByTestId(
    compact ? "background-work-panel-content" : "background-work-panel",
  );
  if (compact) {
    await page
      .getByRole("button", { name: "Bottom sheet backdrop" })
      .click({ position: { x: 12, y: 12 } });
  } else {
    await page.keyboard.press("Escape");
  }
  await expect(panel).toBeHidden();
}

async function expectBackgroundAgentRunning(page: Page): Promise<void> {
  await expect(page.getByTestId("workspace-status-indicator-running").first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop agent", exact: true })).toHaveCount(0);
}

async function expectAssistantReply(page: Page, text: string): Promise<void> {
  await expect(page.getByTestId("assistant-message").filter({ hasText: text }).last()).toBeVisible({
    timeout: 120_000,
  });
}

async function expectBackgroundPill(page: Page): Promise<void> {
  await expect(page.getByRole("button", { name: "1 background task" })).toBeVisible();
}

async function expectBackgroundWorkOnAnotherClient(page: Page): Promise<void> {
  const another = await page.context().newPage();
  try {
    await another.goto(page.url());
    await openBackgroundWork(another, false);
  } finally {
    await another.close();
  }
}

const claudeBackgroundPrompt =
  "Use Bash with run_in_background to run exactly sleep 120. Do not wait for it. Reply SPAWNED immediately.";
const backgroundHello = "Reply exactly HELLO without stopping the background command.";

type ClaudeFixture = Awaited<ReturnType<typeof startClaudeLoopback>>;

async function createClaudeAgent(fixture: ClaudeFixture, model: "haiku" | "opus" = "haiku") {
  return fixture.client.createAgent({
    provider: "claude", modeId: "default", model,
    cwd: fixture.cwd, workspaceId: fixture.workspace.id,
  });
}

async function allowClaudeCommand(page: Page, tool: "Bash" | "Monitor") {
  await waitForPermissionPrompt(page);
  const card = page.getByTestId("permission-request-question").first().locator("..");
  await expect(card).toContainText(tool);
  await card.getByRole("button", { name: "Allow once", exact: true }).click();
}

async function submitClaudeBackgroundCommand(page: Page, prompt: string, count = 1) {
  await submitMessageWithButton(page, prompt);
  for (let i = 0; i < count; i++) await allowClaudeCommand(page, "Bash");
  await expectAssistantReply(page, "SPAWNED");
}

async function expectWorkspaceRunning(page: Page, fixture: ClaudeFixture): Promise<void> {
  const row = page.getByTestId(
    `sidebar-workspace-row-${fixture.serverId}:${fixture.workspace.id}`,
  );
  await row.scrollIntoViewIfNeeded();
  await expect(row.getByTestId("workspace-status-indicator-running")).toBeVisible({
    timeout: 30_000,
  });
}

for (const [name, compact, dark, screenshot] of [
  ["keeps background work visible while accepting another turn", false, false, "claude-background"],
  ["background work remains readable in dark mode", false, true, "claude-background-dark"],
  ["background work opens in a compact sheet", true, false, "claude-background-compact"],
] as const) {
  metroTest(`Claude ${name}`, async ({ page }, testInfo) => {
    metroTest.setTimeout(120_000);
    if (compact) await page.setViewportSize({ width: 390, height: 844 });
    if (dark) {
      await page.addInitScript(() => {
        localStorage.setItem("@pilsner:app-settings", JSON.stringify({ theme: "pureBlack" }));
      });
    }
    const fixture = await startClaudeLoopback();
    try {
      const agent = await createClaudeAgent(fixture);
      await fixture.openAgent(page, agent.id);
      await submitClaudeBackgroundCommand(page, claudeBackgroundPrompt);
      if (!compact && !dark) await expectBackgroundAgentRunning(page);
      await openBackgroundWork(page, compact);
      await page.screenshot({ path: testInfo.outputPath(`${screenshot}.png`), animations: "disabled" });
      if (dark) return;
      await closeBackgroundWork(page, compact);
      await submitMessageWithButton(page, backgroundHello);
      await expectAssistantReply(page, "HELLO");
      await expectBackgroundPill(page);
      if (!compact) await expectBackgroundWorkOnAnotherClient(page);
    } finally {
      await fixture.close();
    }
  });
}

metroTest("Claude background work updates the sidebar before the agent is opened", async ({ page }) => {
  metroTest.setTimeout(120_000);
  const fixture = await startClaudeLoopback();
  try {
    await fixture.seedBrowser(page);
    await gotoAppShell(page);
    const row = page.getByTestId(`sidebar-workspace-row-${fixture.serverId}:${fixture.workspace.id}`);
    await expect(row).toBeVisible();

    const agent = await createClaudeAgent(fixture);
    await fixture.client.sendAgentMessage(agent.id, claudeBackgroundPrompt);
    const pending = async () => (await fixture.client.fetchAgent({ agentId: agent.id }))?.agent.pendingPermissions;
    await expect.poll(pending, { timeout: 30_000 }).toEqual([
      expect.objectContaining({ title: "Approve Claude tool use", description: "Tool: Bash",
      }),
    ]);
    const [request] = (await pending())!;
    await fixture.client.respondToPermission(agent.id, request.id, { behavior: "allow" });
    expect((await fixture.client.waitForFinish(agent.id, 120_000)).status).toBe("idle");
    await expectWorkspaceRunning(page, fixture);
  } finally {
    await fixture.close();
  }
});

async function openNativeBackgroundAgent(page: Page, provider: "codex" | "opencode") {
  if (provider === "codex") {
    const fixture = await startCodexLoopback();
    try {
      const agent = fixture.rpc("agent.create", {
        provider, model: "fixture-model", workspaceId: fixture.host.workspace.id,
        cwd: fixture.host.cwd, title: "Codex native background fixture",
      });
      await fixture.host.openAgent(page, agent.id);
      return {
        close: fixture.close,
        assertModel: async () => expectAssistantReply(page, "SPAWNED"),
        hello: "CODEX_FIXTURE_BG_HELLO",
      };
    } catch (error) {
      await fixture.close();
      throw error;
    }
  }
  const fixture = await startOpenCodeLoopback({ warmCatalog: false, nativeBackground: true });
  try {
    const agent = await fixture.client.createAgent({
      provider, model: plainModel, modeId: "build", workspaceId: fixture.workspace.id, cwd: fixture.cwd,
    });
    await fixture.openAgent(page, agent.id);
    return {
      close: fixture.close,
      async assertOwnedJobs(count: number) {
        await fixture.observeBackgroundProcesses(count);
        const items = await fixture.client.listAgentBackgroundWork(agent.id);
        expect(items).toHaveLength(count);
        const other = await fixture.client.createAgent({
          provider, model: plainModel, modeId: "build", workspaceId: fixture.workspace.id, cwd: fixture.cwd,
        });
        expect(await fixture.client.listAgentBackgroundWork(other.id)).toEqual([]);
        expect(items[0]).toMatchObject({ canStop: true, stopToken: expect.any(String) });
        await expect(fixture.client.stopAgentBackgroundWork(other.id, items[0])).rejects.toThrow();
        expect(await fixture.client.listAgentBackgroundWork(agent.id)).toHaveLength(count);
      },
      async stopSelectedJob(panel: Locator, command: string) {
        // The command is visible to the owner even when the row has a generic title.
        await panel.getByText(command).locator("../..").getByRole("button", { name: /^Stop / }).click();
        await fixture.expectBackgroundProcessStopped(0);
        await fixture.expectBackgroundProcessRunning(1);
      },
      assertModel: async () => {
        await expect.poll(() => fixture.getBackgroundShellContract(), {
          message: "The pinned OpenCode runtime must advertise a native background shell",
          timeout: 10_000,
        }).not.toBeNull();
        expect(fixture.getBackgroundShellContract()).toBe(true);
        await expectAssistantReply(page, "SPAWNED");
      },
      hello: "OPENCODE_FIXTURE_BG_HELLO",
    };
  } catch (error) {
    await fixture.close();
    throw error;
  }
}

for (const provider of ["codex", "opencode"] as const) {
  const marker = provider.toUpperCase() + "_FIXTURE_BG_";
  metroTest(`${provider} keeps a live command visible after its turn`, async ({ page }, testInfo) => {
    metroTest.setTimeout(90_000);
    const fixture = await openNativeBackgroundAgent(page, provider);
    try {
      await submitMessageWithButton(page, marker + "SINGLE");
      await fixture.assertModel();
      await expectBackgroundAgentRunning(page);
      await openBackgroundWork(page, false);
      await fixture.assertOwnedJobs?.(1);
      await page.screenshot({
        path: testInfo.outputPath(`${provider}-background.png`), animations: "disabled",
      });
      await closeBackgroundWork(page, false);
      await submitMessageWithButton(page, fixture.hello);
      await expectAssistantReply(page, "HELLO");
      await expectBackgroundPill(page);
      await expectBackgroundWorkOnAnotherClient(page);
    } finally {
      await fixture.close();
    }
  });

  metroTest(`${provider} stops selected background work after the turn`, async ({ page }, testInfo) => {
    metroTest.setTimeout(100_000);
    const fixture = await openNativeBackgroundAgent(page, provider);
    try {
      await submitMessageWithButton(page, marker + "PAIR");
      await fixture.assertModel();
      const panel = await openBackgroundInventory(page, {
        compact: false, count: 2, timeout: 20_000,
      });
      await expectBackgroundItems(panel, "sleep 180", "sleep 181");
      await fixture.assertOwnedJobs?.(2);
      if (fixture.stopSelectedJob) await fixture.stopSelectedJob(panel, "sleep 180");
      else await stopBackgroundItem(panel, "sleep 180");
      await expectStoppedItemAndSibling(panel, "sleep 180", "sleep 181");
      await page.screenshot({
        path: testInfo.outputPath(`${provider}-background-stop.png`), animations: "disabled",
      });
      await closeBackgroundWork(page, false);
      await submitMessageWithButton(page, fixture.hello);
      await expectAssistantReply(page, "HELLO");
      await expectBackgroundPill(page);
    } finally {
      await fixture.close();
    }
  });
}

metroTest("Claude stops selected background work after the turn", async ({ page }, testInfo) => {
  metroTest.setTimeout(120_000);
  const fixture = await startClaudeLoopback();
  try {
    const agent = await createClaudeAgent(fixture);
    await fixture.openAgent(page, agent.id);
    await submitClaudeBackgroundCommand(
      page,
      "Use Bash with run_in_background to start sleep 180 and sleep 181 as two separate background commands. Do not wait for them. Reply SPAWNED immediately.",
      2,
    );
    const panel = await openBackgroundInventory(page, { compact: false, count: 2, timeout: 60_000 });
    await expectBackgroundItems(panel, "sleep 180", "sleep 181");
    await stopBackgroundItem(panel, "sleep 180");
    await expectStoppedItemAndSibling(panel, "sleep 180", "sleep 181");
    await page.screenshot({ path: testInfo.outputPath("claude-background-stop.png"), animations: "disabled" });
    await closeBackgroundWork(page, false);
    await submitMessageWithButton(page, backgroundHello);
    await expectAssistantReply(page, "HELLO");
    await expectBackgroundPill(page);
  } finally {
    await fixture.close();
  }
});

metroTest("Claude stops a selected monitor in the compact sheet", async ({ page }, testInfo) => {
  metroTest.setTimeout(120_000);
  await page.setViewportSize({ width: 390, height: 844 });
  const fixture = await startClaudeLoopback();
  try {
    const agent = await createClaudeAgent(fixture, "opus");
    await fixture.openAgent(page, agent.id);
    await submitMessageWithButton(
      page,
      'Use exactly two separate Monitor tool calls, each with command `sleep 150`, timeout_ms 150000, persistent false, descriptions "probe monitor one" and "probe monitor two". Launch both independently, do not wait, then reply SPAWNED. Do not use any other tools.',
    );
    await allowClaudeCommand(page, "Monitor");
    await allowClaudeCommand(page, "Monitor");
    await expectAssistantReply(page, "SPAWNED");
    const panel = await openBackgroundInventory(page, { compact: true, count: 2, timeout: 30_000 });
    await expectBackgroundItems(panel, "probe monitor one", "probe monitor two");
    await expect(panel.getByText("sleep 150", { exact: true })).toHaveCount(2);
    await page.screenshot({ path: testInfo.outputPath("claude-monitors.png"), animations: "disabled" });
    await stopBackgroundItem(panel, "probe monitor one");
    await expectStoppedItemAndSibling(panel, "probe monitor one", "probe monitor two");
    await page.screenshot({ path: testInfo.outputPath("claude-monitor-stop.png"), animations: "disabled" });
    await closeBackgroundWork(page, true);
    await submitMessageWithButton(page, "Reply exactly HELLO without stopping the background monitor.");
    await expectAssistantReply(page, "HELLO");
    await expectBackgroundPill(page);
    await fixture.client.sendAgentMessage(agent.id, "Use Bash to run sleep 20 in the foreground, then reply WAITED.");
    await allowClaudeCommand(page, "Bash");
    await expect(page.getByRole("button", { name: "Stop agent", exact: true })).toBeVisible({
      timeout: 30_000,
    });
    await fixture.client.sendAgentMessage(
      agent.id,
      "Reply exactly INTERRUPTED without stopping the background monitor.",
      { activeTurnBehavior: "interrupt" },
    );
    expect((await fixture.client.waitForFinish(agent.id, 120_000)).status).toBe("idle");
    await expectAssistantReply(page, "INTERRUPTED");
    await expectBackgroundPill(page);
    await expect
      .poll(async () => fixture.client.listAgentBackgroundWork(agent.id))
      .toEqual(
        expect.arrayContaining([
          expect.objectContaining({ description: "probe monitor two", kind: "monitor" }),
        ]),
      );
  } finally {
    await fixture.close();
  }
});

metroTest("Claude shows monitor description and command in the wide track", async ({ page }, testInfo) => {
  metroTest.setTimeout(120_000);
  const fixture = await startClaudeLoopback();
  try {
    const agent = await createClaudeAgent(fixture, "opus");
    await fixture.openAgent(page, agent.id);
    await submitMessageWithButton(
      page,
      'Use Monitor with command `sleep 150`, timeout_ms 150000, persistent false, description "Watch the build". Do not wait; reply SPAWNED. Do not use other tools.',
    );
    await allowClaudeCommand(page, "Monitor");
    await expectAssistantReply(page, "SPAWNED");
    await expectBackgroundAgentRunning(page);
    await expectWorkspaceRunning(page, fixture);
    const panel = await openBackgroundInventory(page, { compact: false, count: 1, timeout: 30_000 });
    await expect(panel).toContainText("Watch the build");
    await expect(panel).toContainText("sleep 150");
    await expect(panel.getByRole("button", { name: "Stop Watch the build" })).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("claude-monitor-wide.png"), animations: "disabled" });
  } finally {
    await fixture.close();
  }
});
