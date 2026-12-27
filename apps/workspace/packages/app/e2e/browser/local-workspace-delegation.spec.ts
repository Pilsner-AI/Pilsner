import { metroTest as test } from "../support/fixtures";
import { expect } from "@playwright/test";
import { DELEGATION_MODEL_LABEL, seedLocalDelegation } from "../support/helpers/local-delegation";
import { expectWorkspaceTabVisible } from "../support/helpers/archive-tab";
import {
  openSubagentsTrack,
  openSubagentsTrackRecordingRow,
  watchProvidersSnapshot,
} from "../support/helpers/subagents";

test.skip(!process.env.PILSNER_E2E_BINARY, "Owner-scoped Rust delegation");
test.setTimeout(120_000);

test("granted children show only useful project metadata and open in their real workspace", async ({ page }) => {
  const fleet = await seedLocalDelegation();
  try {
    const sibling = await fleet.createWorkspace("Same project target", fleet.source);
    const elsewhere = await fleet.createWorkspace("Other project target");
    await fleet.grant([sibling, elsewhere]);
    const results = await fleet.delegate({
      Sibling: sibling,
      Elsewhere: elsewhere,
      SameWorkspace: fleet.source,
    }, "Finish the fixture child.");
    const childAt = (name: string, workspaceId: string) => {
      const child = results.get(name);
      expect(child).toMatchObject({
        structuredContent: { parentAgentId: fleet.parent.id, workspaceId },
      });
      if (!child || child.isError) throw new Error(`${name} did not launch`);
      return child.structuredContent.agentId;
    };
    const siblingId = childAt("Sibling", sibling.id);
    const elsewhereId = childAt("Elsewhere", elsewhere.id);
    const localId = childAt("SameWorkspace", fleet.source.id);
    for (const [id, workspaceId] of [[siblingId, sibling.id], [elsewhereId, elsewhere.id], [localId, fleet.source.id]]) {
      await expect.poll(() => fleet.client.fetchAgent({ agentId: id })).toMatchObject({
        agent: { id, workspaceId, parentAgentId: fleet.parent.id, model: "fixture" },
      });
    }
    const catalog = await watchProvidersSnapshot(page, elsewhere.workspaceDirectory, undefined, fleet.port);
    await fleet.openParent(page);
    await expect(page.getByTestId("subagents-track-header")).toBeVisible({ timeout: 30_000 });
    await expect.poll(() => catalog.settled(), { timeout: 15_000 }).toBe(true);
    const frames = await openSubagentsTrackRecordingRow(page, elsewhereId);
    expect(frames.length).toBeGreaterThan(0);
    const last = frames.at(-1)!;
    expect(last.facts).toContain(DELEGATION_MODEL_LABEL);
    expect(last.meta).toContain(elsewhere.projectDisplayName);
    expect(frames).toEqual(frames.map(() => last));

    for (const id of [localId, siblingId]) {
      await expect(page.getByTestId(`subagents-track-row-${id}`)).toBeVisible();
      await expect(page.getByTestId(`subagents-track-row-${id}`)).not.toContainText("main");
      await expect(page.getByTestId(`subagents-track-row-meta-${id}`)).toHaveCount(0);
    }
    await page.getByTestId(`subagents-track-row-${siblingId}`).click();
    await expectWorkspaceTabVisible(page, siblingId);
    await expect(page).toHaveURL((url) => url.pathname.endsWith(`/workspace/${sibling.id}`));
  } finally {
    await fleet.close();
  }
});

test("separately granted workspaces report completion and denied targets never launch", async ({ page }) => {
  const fleet = await seedLocalDelegation();
  try {
    const targets = await Promise.all([1, 2, 3].map((i) => fleet.createWorkspace(`Worker workspace ${i}`)));
    const archived = await fleet.createWorkspace("Archived target");
    const ungranted = await fleet.createWorkspace("Ungranted target");
    await fleet.grant([...targets, archived], [ungranted]);
    const archivedResult = await fleet.client.archiveWorkspace(archived.id);
    expect(archivedResult.error).toBeNull();
    expect(archivedResult.archivedAt).toEqual(expect.any(String));
    const results = await fleet.delegate({
      WorkerOne: targets[0]!,
      WorkerTwo: targets[1]!,
      WorkerThree: targets[2]!,
      ArchivedTarget: archived,
      UngrantedTarget: ungranted,
    }, "hold for fixture completion");
    const workers = ["WorkerOne", "WorkerTwo", "WorkerThree"].map((name, i) => {
      const result = results.get(name);
      expect(result).toMatchObject({
        structuredContent: { parentAgentId: fleet.parent.id, workspaceId: targets[i]!.id },
      });
      if (!result || result.isError) throw new Error(`${name} did not launch`);
      return result.structuredContent.agentId;
    });
    expect(results.get("ArchivedTarget")).toMatchObject({ isError: true });
    expect(results.get("UngrantedTarget")).toMatchObject({ isError: true });
    const active = (await fleet.client.fetchAgents({ scope: "active" })).entries;
    expect(active.filter(({ agent }) =>
      agent.workspaceId === archived.id || agent.workspaceId === ungranted.id,
    )).toEqual([]);
    await fleet.client.waitForFinish(fleet.parent.id, 30_000);
    await fleet.client.clearWorkspaceAttention(fleet.source.id);
    await fleet.openParent(page);
    const row = page.getByTestId(`sidebar-workspace-row-${fleet.serverId}:${fleet.source.id}`);
    const count = page.getByTestId(`sidebar-workspace-waiting-count-${fleet.serverId}:${fleet.source.id}`);
    await expect(row.getByTestId("workspace-status-indicator-waiting")).toBeVisible({ timeout: 30_000 });
    await expect(count).toHaveText("3");
    await openSubagentsTrack(page);
    for (const id of workers) await expect(page.getByTestId(`subagents-track-row-${id}`)).toBeVisible();
    for (const [index, worker] of workers.entries()) {
      await fleet.client.cancelAgent(worker);
      if (index < 2) await expect(count).toHaveText(String(2 - index), { timeout: 30_000 });
    }
    await expect(count).toHaveCount(0, { timeout: 30_000 });
    await expect(row.getByTestId("workspace-status-indicator-waiting")).toHaveCount(0);
  } finally {
    await fleet.close();
  }
});
