import type { Page } from "@playwright/test";
import { test, expect } from "../support/fixtures";
import {
  openAgentRoute,
  seedMockAgentWorkspace,
  type MockAgentWorkspace,
} from "../support/helpers/mock-agent";
import { getServerId } from "../support/helpers/server-id";
import { seedLeadAwaitingWorkers } from "../support/helpers/awaiting-agents";
import {
  closeSidebarDisplayPreferences,
  openSidebarDisplayPage,
  selectSidebarStatusGrouping,
} from "../support/helpers/sidebar";
import {
  createRustSubagent,
  seedParentWithSubagent,
  seedSubagent,
} from "../support/helpers/subagents";
import { seedWorkspace } from "../support/helpers/seed-client";

const rustHost = Boolean(process.env.PILSNER_E2E_BINARY);
const BACKGROUND_COMMAND_MS = 20_000;

function workspaceRow(page: Page, workspaceId: string) {
  return page.getByTestId(`sidebar-workspace-row-${getServerId()}:${workspaceId}`);
}

async function rowHeight(page: Page, workspaceId: string): Promise<number> {
  const box = await workspaceRow(page, workspaceId).boundingBox();
  if (!box) throw new Error("workspace row is not laid out");
  return box.height;
}

function waitingCount(page: Page, workspaceId: string) {
  return page.getByTestId(`sidebar-workspace-waiting-count-${getServerId()}:${workspaceId}`);
}

async function toggleWaitingCount(page: Page): Promise<void> {
  await openSidebarDisplayPage(page, "sidebar-display-show");
  await page.getByRole("menuitem", { name: "Waiting count", exact: true }).click();
  await closeSidebarDisplayPreferences(page);
}

async function seedBackgroundShellAgent(
  title: string,
  commandMs = BACKGROUND_COMMAND_MS,
): Promise<MockAgentWorkspace> {
  return await seedMockAgentWorkspace({
    repoPrefix: "waiting-status-",
    title,
    initialPrompt: `Please start a background shell command for ${commandMs}ms.`,
  });
}

test.describe("Waiting on background work", () => {
  test.describe.configure({ timeout: 120_000 });

  const seeded: MockAgentWorkspace[] = [];

  test.afterEach(async () => {
    for (const workspace of seeded.splice(0)) await workspace.cleanup();
  });

  test("the agent's tab shows waiting, not running, once its turn has ended", async ({ page }) => {
    test.skip(rustHost, "The Rust mock provider does not start background shell commands");
    // The app opens after the agent exists, so the command must outlast a slow startup.
    const subject = await seedBackgroundShellAgent("Tab subject", 90_000);
    seeded.push(subject);
    await openAgentRoute(page, { workspaceId: subject.workspaceId, agentId: subject.agentId });

    await expect(page.getByLabel("Agent waiting").first()).toBeVisible({ timeout: 30_000 });
    await expect(page.getByLabel("Agent running")).toHaveCount(0);
    const pill = page.getByTestId("background-work");
    await expect(pill.getByTestId("status-waiting-ring")).toBeVisible();
    await expect(pill.getByTestId("status-ring")).toHaveCount(0);
  });

  test("the row shows the waiting mark at a steady height, then the unread dot when the command ends", async ({
    page,
  }) => {
    test.skip(rustHost, "The Rust mock provider does not start background shell commands");
    const other = await seedMockAgentWorkspace({
      repoPrefix: "waiting-status-other-",
      title: "Other agent",
      initialPrompt: "Finish this turn.",
    });
    seeded.push(other);
    await other.client.waitForFinish(other.agentId, 20_000);
    await other.client.clearWorkspaceAttention(other.workspaceId);
    await openAgentRoute(page, { workspaceId: other.workspaceId, agentId: other.agentId });

    // The command's timer starts when the agent is seeded, so seed it once the app is open.
    const subject = await seedBackgroundShellAgent("Row subject");
    seeded.push(subject);
    const row = workspaceRow(page, subject.workspaceId);

    await expect(row.getByTestId("workspace-status-indicator-waiting")).toBeVisible({
      timeout: 30_000,
    });
    const waitingHeight = await rowHeight(page, subject.workspaceId);

    await expect(row.getByTestId("workspace-status-indicator-attention")).toBeVisible({
      timeout: BACKGROUND_COMMAND_MS + 15_000,
    });
    expect(await rowHeight(page, subject.workspaceId)).toBe(waitingHeight);
  });

  test("status grouping files the row under Waiting, then under Ready to review", async ({
    page,
  }) => {
    test.skip(rustHost, "The Rust mock provider does not start background shell commands");
    const other = await seedMockAgentWorkspace({
      repoPrefix: "waiting-status-other-",
      title: "Other agent",
      initialPrompt: "Finish this turn.",
    });
    seeded.push(other);
    await other.client.waitForFinish(other.agentId, 20_000);
    await other.client.clearWorkspaceAttention(other.workspaceId);
    await openAgentRoute(page, { workspaceId: other.workspaceId, agentId: other.agentId });
    await selectSidebarStatusGrouping(page);

    const subject = await seedBackgroundShellAgent("Grouped subject");
    seeded.push(subject);
    const rowTestId = `sidebar-workspace-row-${getServerId()}:${subject.workspaceId}`;
    const group = (bucket: string) => page.getByTestId(`sidebar-status-group-rows-${bucket}`);

    await expect(group("waiting").getByTestId(rowTestId)).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId("sidebar-status-group-waiting")).toContainText("Waiting");
    await expect(group("running").getByTestId(rowTestId)).toHaveCount(0);

    await expect(group("attention").getByTestId(rowTestId)).toBeVisible({
      timeout: BACKGROUND_COMMAND_MS + 15_000,
    });
    await expect(group("waiting").getByTestId(rowTestId)).toHaveCount(0);
  });

  test("the row counts the background work, never changes height, and follows the Waiting count toggle", async ({
    page,
  }) => {
    test.skip(rustHost, "The Rust mock provider does not start background shell commands");
    const other = await seedMockAgentWorkspace({
      repoPrefix: "waiting-status-other-",
      title: "Other agent",
      initialPrompt: "Finish this turn.",
    });
    seeded.push(other);
    await other.client.waitForFinish(other.agentId, 20_000);
    await other.client.clearWorkspaceAttention(other.workspaceId);
    await openAgentRoute(page, { workspaceId: other.workspaceId, agentId: other.agentId });

    const subject = await seedBackgroundShellAgent("Counted subject", 90_000);
    seeded.push(subject);
    const row = workspaceRow(page, subject.workspaceId);
    const count = waitingCount(page, subject.workspaceId);

    await expect(row.getByTestId("workspace-status-indicator-waiting")).toBeVisible({
      timeout: 30_000,
    });
    await expect(count).toHaveText("1");
    await expect(count.getByTestId("status-waiting-ring")).toBeVisible();
    const withCount = await rowHeight(page, subject.workspaceId);

    await toggleWaitingCount(page);
    await expect(count).toHaveCount(0);
    await expect(row.getByTestId("workspace-status-indicator-waiting")).toBeVisible();
    expect(await rowHeight(page, subject.workspaceId)).toBe(withCount);

    await toggleWaitingCount(page);
    await expect(count).toHaveText("1");
  });

  test("a lead waiting on agents in other workspaces shows waiting and a count that drops as each reports", async ({
    page,
  }) => {
    test.skip(rustHost, "Rust MCP creation cannot cross a workspace boundary");
    const fleet = await seedLeadAwaitingWorkers(3);
    try {
      await openAgentRoute(page, {
        workspaceId: fleet.lead.workspaceId,
        agentId: fleet.lead.agentId,
      });
      const row = workspaceRow(page, fleet.lead.workspaceId);
      const count = waitingCount(page, fleet.lead.workspaceId);

      await expect(row.getByTestId("workspace-status-indicator-waiting")).toBeVisible({
        timeout: 30_000,
      });
      await expect(count).toHaveText("3");

      await fleet.workers[0]?.finish();
      await expect(count).toHaveText("2", { timeout: 30_000 });
      await fleet.workers[1]?.finish();
      await expect(count).toHaveText("1", { timeout: 30_000 });
      await fleet.workers[2]?.finish();
      await expect(count).toHaveCount(0, { timeout: 30_000 });
      await expect(row.getByTestId("workspace-status-indicator-waiting")).toHaveCount(0);
    } finally {
      await fleet.cleanup();
    }
  });

  test("the subagent pill counts a child that only waits on background work as waiting", async ({
    page,
  }) => {
    test.skip(rustHost, "The Rust mock provider does not start background shell commands");
    const workspace = await seedWorkspace({ repoPrefix: "waiting-status-pill-" });
    try {
      const agents = await seedParentWithSubagent(workspace, {
        parentTitle: "Pill parent",
        childTitle: "Working child",
      });
      const waitingChild = await seedSubagent(workspace, {
        parentId: agents.parent.id,
        title: "Waiting child",
      });
      await workspace.client.sendAgentMessage(
        agents.child.id,
        "Please hold a running shell tool call for 90000ms.",
      );
      await workspace.client.sendAgentMessage(
        waitingChild.id,
        "Please start a background shell command for 90000ms.",
      );
      await openAgentRoute(page, { workspaceId: agents.workspaceId, agentId: agents.parent.id });

      const pill = page.getByTestId("subagents-track-header");
      await expect(pill).toContainText("1 working", { timeout: 30_000 });
      await expect(pill).toContainText("1 waiting");
      await expect(pill.getByTestId("status-waiting-ring")).toHaveCount(1);
    } finally {
      await workspace.cleanup();
    }
  });
});


test("a Rust lead waits for its same-workspace workers and updates the sidebar as they report", async ({
  page,
}) => {
  test.skip(!rustHost, "Rust same-workspace coverage");
  const subject = await seedMockAgentWorkspace({
    repoPrefix: "waiting-local-lead-",
    title: "Lead",
    initialPrompt: "Finish this turn.",
  });
  const workers = new Set<string>();
  try {
    await subject.client.waitForFinish(subject.agentId, 20_000);
    await subject.client.clearWorkspaceAttention(subject.workspaceId);
    const workspace = { repoPath: subject.cwd, workspaceId: subject.workspaceId };
    await openAgentRoute(page, { workspaceId: subject.workspaceId, agentId: subject.agentId });
    await selectSidebarStatusGrouping(page);
    const tabWaiting = page.getByLabel("Agent waiting", { exact: true }).first();
    const count = waitingCount(page, subject.workspaceId);
    await expect(tabWaiting).toHaveCount(0);
    await expect(count).toHaveCount(0);
    for (let index = 1; index <= 3; index++) {
      const worker = await createRustSubagent(workspace, {
        parentId: subject.agentId,
        title: `Worker ${index}`,
        model: "five-minute-stream",
        initialPrompt: "Wait for fixture cancellation.",
        background: true,
        notifyOnFinish: true,
      });
      workers.add(worker.id);
      await subject.client.waitForAgentUpsert(worker.id, (agent) => agent.status === "running");
      await expect(tabWaiting).toBeVisible();
      await expect(count).toHaveText(String(index));
    }
    const row = workspaceRow(page, subject.workspaceId);
    const rowTestId = `sidebar-workspace-row-${getServerId()}:${subject.workspaceId}`;
    const waitingGroup = page.getByTestId("sidebar-status-group-rows-waiting").getByTestId(rowTestId);
    await expect(waitingGroup).toBeVisible();
    await expect(count.getByTestId("status-waiting-ring")).toBeVisible();
    const height = await rowHeight(page, subject.workspaceId);
    await toggleWaitingCount(page);
    await expect(count).toHaveCount(0);
    await expect(row.getByRole("status", { name: "Waiting", exact: true })).toBeVisible();
    expect(await rowHeight(page, subject.workspaceId)).toBe(height);
    await toggleWaitingCount(page);
    await expect(count).toHaveText("3");

    for (const id of workers) {
      await subject.client.cancelAgent(id);
      workers.delete(id);
      if (workers.size > 0) await expect(count).toHaveText(String(workers.size));
    }
    await expect(count).toHaveCount(0);
    await expect(tabWaiting).toHaveCount(0);
    await expect(waitingGroup).toHaveCount(0);
    expect(await rowHeight(page, subject.workspaceId)).toBe(height);
  } finally {
    await subject.client.cancelAgent(subject.agentId).catch(() => undefined);
    await Promise.allSettled([...workers].map((id) => subject.client.cancelAgent(id)));
    await subject.cleanup();
  }
});

test("a Rust subagent awaiting a same-workspace worker counts as waiting", async ({ page }) => {
  test.skip(!rustHost, "Rust same-workspace coverage");
  const workspace = await seedWorkspace({ repoPrefix: "waiting-local-pill-" });
  const running = new Set<string>();
  let waiterId: string | undefined;
  try {
    const { parent, child: waiter } = await seedParentWithSubagent(workspace, {
      parentTitle: "Pill parent",
      childTitle: "Waiting child",
    });
    waiterId = waiter.id;
    const worker = await createRustSubagent(workspace, {
      parentId: parent.id,
      title: "Working child",
      model: "five-minute-stream",
      initialPrompt: "Keep working.",
    });
    running.add(worker.id);
    await openAgentRoute(page, { workspaceId: workspace.workspaceId, agentId: parent.id });
    const pill = page.getByTestId("subagents-track-header");
    await expect(pill).toContainText("1 working", { timeout: 30_000 });
    await expect(pill.getByTestId("status-waiting-ring")).toHaveCount(0);
    const background = await createRustSubagent(workspace, {
      parentId: waiter.id,
      title: "Background worker",
      model: "five-minute-stream",
      initialPrompt: "Keep working.",
      background: true,
      notifyOnFinish: true,
    });
    running.add(background.id);
    await expect(pill).toContainText("1 waiting");
    await expect(pill.getByTestId("status-waiting-ring")).toHaveCount(1);
    await expect(pill).toContainText("1 working");
  } finally {
    try {
      if (waiterId) await workspace.client.cancelAgent(waiterId);
      // A background child is hidden from the normal active directory, so the
      // generic workspace cleanup cannot discover it to wait for cancellation.
      for (const id of running) {
        await workspace.client.cancelAgent(id);
        await workspace.client.waitForFinish(id, 20_000);
      }
    } finally {
      await workspace.cleanup();
    }
  }
});
