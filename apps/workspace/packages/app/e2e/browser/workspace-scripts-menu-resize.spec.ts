import { test, expect } from "../support/fixtures";
import { createTempGitRepo } from "../support/helpers/workspace";
import {
  connectWorkspaceSetupClient,
  setupCommandOutput,
  createWorkspaceThroughDaemon,
  openWorkspaceScriptsMenu,
  seedProjectForWorkspaceSetup,
  startWorkspaceScriptFromMenu,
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
        check: {
          type: "script",
          command: "echo ran >> .fixture-check; exit 17",
        },
        web: {
          type: "service",
          command:
            "node -e \"const http = require('http'); const s = http.createServer((q,r) => r.end('ok')); s.listen(process.env.PORT || 3000, () => console.log('listening on ' + s.address().port))\"",
        },
      },
    },
  });

  try {
    // createWorkspaceThroughDaemon creates and trusts the source. Creating a
    // second source for the same directory makes the trusted ID ambiguous.
    const rustHost = Boolean(process.env.PILSNER_E2E_BINARY);
    if (!rustHost) await seedProjectForWorkspaceSetup(client, repo.path);
    const completed = rustHost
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
    if (rustHost) {
      // createWorkspaceThroughDaemon already starts the trusted setup.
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
    if (rustHost) {
      await expect(menu).toContainText("Run did not finish during the wait.");
      const recheck = page.getByTestId("workspace-script-web-check-result");
      await recheck.click();
      await expect(menu).toContainText("Checking run result");
      await expect(menu).toContainText("Run did not finish during the wait.");
      const service = (await client.listWorkspaceScripts(workspace.id)).scripts
        ?.find((script) => script.scriptName === "web");
      expect(service?.lifecycle).toBe("running");
      await startWorkspaceScriptFromMenu(page, "check");
      await expect(menu).toContainText("Run exited with code 17.");
      const run = (await client.listWorkspaceScripts(workspace.id)).scripts
        ?.find((script) => script.scriptName === "check");
      expect(run?.exitCode).toBe(17);
      expect(await readFile(join(workspace.workspaceDirectory, ".fixture-check"), "utf8")).toBe("ran\n");
    }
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
