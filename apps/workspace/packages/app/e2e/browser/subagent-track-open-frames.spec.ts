import { test, expect } from "../support/fixtures";
import { openAgentRoute } from "../support/helpers/mock-agent";
import { seedWorkspace } from "../support/helpers/seed-client";
import {
  openSubagentsTrackRecordingRow,
  seedSubagent,
  seedSubagentInOtherProject,
  watchProvidersSnapshot,
} from "../support/helpers/subagents";

const rustHost = Boolean(process.env.PILSNER_E2E_BINARY);

test("a same-workspace child has its final model facts on the first frame", async ({ page }) => {
  test.skip(!rustHost, "Rust same-workspace coverage");
  const workspace = await seedWorkspace({ repoPrefix: "subagent-open-local-" });
  try {
    const parent = await workspace.client.createAgent({
      provider: "mock",
      cwd: workspace.repoPath,
      workspaceId: workspace.workspaceId,
      title: "Parent agent",
      modeId: "load-test",
      model: "ten-second-stream",
    });
    const child = await seedSubagent(workspace, {
      parentId: parent.id,
      title: "Local subagent",
      thinkingOptionId: "high",
    });
    const catalog = await watchProvidersSnapshot(page, workspace.repoPath);

    await openAgentRoute(page, { workspaceId: workspace.workspaceId, agentId: parent.id });
    await expect(page.getByTestId("subagents-track-header")).toBeVisible({ timeout: 30_000 });
    await expect.poll(() => catalog.settled(), { timeout: 15_000 }).toBe(true);

    const frames = await openSubagentsTrackRecordingRow(page, child.id);
    expect(frames.length).toBeGreaterThan(0);
    const settled = frames[frames.length - 1]!;
    expect(settled.facts).toBe("Ten second stream · High · Load test");
    expect(settled.meta).toBeNull();
    expect(frames).toEqual(frames.map(() => settled));
  } finally {
    await workspace.cleanup();
  }
});

test("a subagent row opens with its final model name and project, and nothing moves", async ({
  page,
}) => {
  test.skip(rustHost, "Rust MCP creation cannot cross a project boundary");
  const parentWorkspace = await seedWorkspace({ repoPrefix: "subagent-open-parent-" });
  const childWorkspace = await seedWorkspace({ repoPrefix: "subagent-open-child-" });
  try {
    const parent = await parentWorkspace.client.createAgent({
      provider: "mock",
      cwd: parentWorkspace.repoPath,
      workspaceId: parentWorkspace.workspaceId,
      title: "Parent agent",
      modeId: "load-test",
      model: "ten-second-stream",
    });
    // Another project's directory, so the row reads a model catalog the parent's composer has not.
    const child = await seedSubagentInOtherProject(parentWorkspace, childWorkspace, {
      parentId: parent.id,
      title: "Subagent in another project",
    });
    const childCatalog = await watchProvidersSnapshot(page, child.cwd);

    await openAgentRoute(page, { workspaceId: parentWorkspace.workspaceId, agentId: parent.id });
    await expect(page.getByTestId("subagents-track-header")).toBeVisible({ timeout: 30_000 });
    await expect
      .poll(() => childCatalog.settled(), {
        message: "the subagent's model catalog loads while the pill is on screen, before it opens",
        timeout: 15_000,
      })
      .toBe(true);

    const frames = await openSubagentsTrackRecordingRow(page, child.id);

    expect(frames.length).toBeGreaterThan(0);
    const settled = frames[frames.length - 1]!;
    expect(settled.facts).toBe("Ten second stream · High · Load test");
    expect(settled.meta).toContain(childWorkspace.projectDisplayName);
    // Every painted frame, the first included, shows the settled row at the settled size.
    expect(frames).toEqual(frames.map(() => settled));
  } finally {
    await parentWorkspace.cleanup();
    await childWorkspace.cleanup();
  }
});
