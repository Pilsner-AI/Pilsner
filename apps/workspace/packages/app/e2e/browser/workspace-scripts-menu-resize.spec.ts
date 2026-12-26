import { test, expect } from "../support/fixtures";
import { createTempGitRepo } from "../support/helpers/workspace";
import {
  connectWorkspaceSetupClient,
  setupCommandOutput,
  createWorkspaceThroughDaemon,
  openProjectViaDaemon,
  openWorkspaceScriptsMenu,
  seedProjectForWorkspaceSetup,
  startWorkspaceScriptFromMenu,
  trustRustFixtureWorkspaces,
  waitForWorkspaceSetupProgress,
} from "../support/helpers/workspace-setup";
import { waitForWorkspaceTabsVisible } from "../support/helpers/workspace-tabs";
import { getServerId } from "../support/helpers/server-id";
import { buildHostWorkspaceRoute } from "../../src/utils/host-routes";

test("scripts menu resizes when a service row grows after launch", async ({ page }) => {
  const client = await connectWorkspaceSetupClient();
  let serviceWorkspaceId: string | undefined;
  const repo = await createTempGitRepo("script-menu-resize-", {
    paseoConfig: {
      worktree: {
        setup: ["echo setup complete | tee .fixture-setup"],
      },
      scripts: {
        web: {
          type: "service",
          command:
            "node -e \"const http = require('http'); const s = http.createServer((q,r) => r.end('ok')); s.listen(process.env.PORT || 3000, () => console.log('listening on ' + s.address().port))\"",
        },
      },
    },
  });

  try {
    const source = process.env.PILSNER_E2E_BINARY
      ? await openProjectViaDaemon(client, repo.path)
      : null;
    if (!source) await seedProjectForWorkspaceSetup(client, repo.path);
    const completed = source
      ? null
      : waitForWorkspaceSetupProgress(
          client,
          (payload) =>
            payload.status === "completed" &&
            setupCommandOutput(payload.detail).includes("setup complete"),
        );
    const workspace = await createWorkspaceThroughDaemon(client, {
      cwd: repo.path,
      worktreeSlug: `script-menu-resize-${Date.now()}`,
    });
    if (source) {
      await trustRustFixtureWorkspaces(client, source.id, workspace.id);
      const setup = await client.runWorkspaceSetup(workspace.id);
      expect(setup).toMatchObject({ started: true, error: null });
      await expect
        .poll(async () => (await client.fetchWorkspaceSetupStatus(workspace.id)).snapshot?.status)
        .toBe("completed");
      const marker = await readFile(join(workspace.workspaceDirectory, ".fixture-setup"), "utf8");
      expect(marker).toBe("setup complete\n");
    }
    await completed;

    await page.setViewportSize({ width: 1440, height: 900 });
    const inventory = await client.listWorkspaceScripts(workspace.id);
    expect(inventory.error).toBeNull();
    expect(inventory.scripts?.map((script) => script.scriptName)).toContain("web");
    await page.goto(buildHostWorkspaceRoute(getServerId(), workspace.id));
    await waitForWorkspaceTabsVisible(page);
    await openWorkspaceScriptsMenu(page);

    const menu = page.getByTestId("workspace-scripts-menu");
    const before = await menu.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return {
        height: rect.height,
        clientHeight: element.clientHeight,
        scrollHeight: element.scrollHeight,
      };
    });

    serviceWorkspaceId = workspace.id;
    await startWorkspaceScriptFromMenu(page, "web");
    await expect(menu).toContainText("localhost:", { timeout: 15_000 });

    const after = await menu.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      const firstChild = element.firstElementChild;
      const childRect = firstChild?.getBoundingClientRect();
      return {
        height: rect.height,
        clientHeight: element.clientHeight,
        scrollHeight: element.scrollHeight,
        childHeight: childRect?.height ?? 0,
      };
    });

    expect(after.height).toBeGreaterThan(before.height);
    expect(after.scrollHeight).toBeLessThanOrEqual(after.clientHeight + 1);
    expect(after.childHeight).toBeGreaterThan(before.height);
  } finally {
    if (serviceWorkspaceId) {
      await client.stopWorkspaceScript(serviceWorkspaceId, "web").catch(() => undefined);
    }
    await client.close();
    await repo.cleanup();
  }
});
import { readFile } from "node:fs/promises";
import { join } from "node:path";
