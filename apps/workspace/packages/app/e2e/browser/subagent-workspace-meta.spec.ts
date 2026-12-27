import { execFileSync } from "node:child_process";
import { test, expect } from "../support/fixtures";
import { expectWorkspaceTabVisible } from "../support/helpers/archive-tab";
import { openAgentRoute } from "../support/helpers/mock-agent";
import { gotoWorkspace } from "../support/helpers/launcher";
import { seedWorkspace } from "../support/helpers/seed-client";
import {
  expectSubagentRowVisible,
  openSubagentsTrack,
  seedParentWithCrossWorkspaceSubagent,
  seedParentWithSubagent,
  seedSubagent,
} from "../support/helpers/subagents";
import { waitForSidebarHydration } from "../support/helpers/workspace-ui";

const rustHost = Boolean(process.env.PILSNER_E2E_BINARY);

test("a same-workspace child adds no meta line or branch and opens in a tab", async ({ page }) => {
  test.skip(!rustHost, "Rust same-workspace coverage");
  const workspace = await seedWorkspace({ repoPrefix: "subagent-local-meta-" });
  try {
    const branch = execFileSync("git", ["-C", workspace.repoPath, "branch", "--show-current"], {
      encoding: "utf8",
    }).trim();
    const { parent, child, workspaceId } = await seedParentWithSubagent(workspace, {
      parentTitle: "Parent agent",
      childTitle: "Same-workspace subagent",
    });

    await openAgentRoute(page, { workspaceId, agentId: parent.id });
    await openSubagentsTrack(page);
    await expectSubagentRowVisible(page, child.id);
    const row = page.getByTestId(`subagents-track-row-${child.id}`);
    await expect(row).not.toContainText(branch);
    await expect(page.getByTestId(`subagents-track-row-meta-${child.id}`)).toHaveCount(0);
    await row.click();
    await expectWorkspaceTabVisible(page, child.id);
  } finally {
    await workspace.cleanup();
  }
});

test("a subagent in another workspace of the same project adds no meta line and no branch", async ({
  page,
}) => {
  test.skip(rustHost, "Rust MCP creation cannot cross a workspace boundary");
  const seeded = await seedWorkspace({ repoPrefix: "subagent-workspace-meta-" });
  try {
    const branch = execFileSync("git", ["-C", seeded.repoPath, "branch", "--show-current"], {
      encoding: "utf8",
    }).trim();
    const agents = await seedParentWithCrossWorkspaceSubagent(seeded, {
      parentTitle: "Parent agent",
      childTitle: "Cross-workspace subagent",
    });
    const sibling = await seedSubagent(seeded, {
      parentId: agents.parent.id,
      title: "Same-workspace subagent",
    });

    await gotoWorkspace(page, agents.parent.workspaceId);
    await waitForSidebarHydration(page);
    await openSubagentsTrack(page);
    await expectSubagentRowVisible(page, agents.child.id);
    await expectSubagentRowVisible(page, sibling.id);

    // Same project, no change request and no diff: nothing to add, and never the branch.
    const childRow = page.getByTestId(`subagents-track-row-${agents.child.id}`);
    await expect(childRow).not.toContainText(branch);
    await expect(page.getByTestId(`subagents-track-row-meta-${agents.child.id}`)).toHaveCount(0);
    await expect(page.getByTestId(`subagents-track-row-meta-${sibling.id}`)).toHaveCount(0);

    await page.getByTestId(`subagents-track-row-${agents.child.id}`).click();
    await expectWorkspaceTabVisible(page, agents.child.id);
  } finally {
    await seeded.cleanup();
  }
});
