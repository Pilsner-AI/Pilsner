import { execFileSync } from "node:child_process";
import { readFile, unlink, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import path from "node:path";
import { expect, test } from "../support/fixtures";
import { gotoAppShell } from "../support/helpers/app";
import { connectNewWorkspaceDaemonClient } from "../support/helpers/new-workspace";
import { connectSeedClient } from "../support/helpers/seed-client";
import { getServerId } from "../support/helpers/server-id";
import { syntheticProviderHostConfig } from "../support/helpers/synthetic-provider-host";
import { createTempGitRepo } from "../support/helpers/workspace";
import { openArchivedWorkspaceFromSidebar } from "../support/helpers/workspace-recovery";
import { waitForSidebarHydration, waitForWorkspaceInSidebar } from "../support/helpers/workspace-ui";

const rust = Boolean(process.env.PILSNER_E2E_BINARY);
if (rust) {
  test.use({
    e2eDaemonConfig: {
      ...syntheticProviderHostConfig(),
      forge: {
        git: "/usr/bin/git",
        gh: path.resolve("e2e/fixtures/github-readonly.py"),
        allowNetwork: true,
      },
    },
  });
}

function git(cwd: string, ...args: string[]): string {
  return execFileSync("/usr/bin/git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

test("a merged clean worktree archives once and survives manual restoration", async ({ page }) => {
  test.skip(!rust, "Exercises the Rust host and a synthetic forge");
  test.setTimeout(120_000);
  const repo = await createTempGitRepo("merge-archive-", { withRemote: true });
  const client = await connectNewWorkspaceDaemonClient();
  const seed = await connectSeedClient();
  try {
    expect((await client.getDaemonConfig()).config.autoArchiveAfterMerge).toBe(false);
    const project = await seed.createWorkspace({ source: { kind: "directory", path: repo.path } });
    expect(project.workspace?.id).toBeTruthy();
    const response = await client.createPaseoWorktree({
      cwd: repo.path,
      worktreeSlug: "merged-topic",
    });
    if (!response.workspace || response.error) {
      throw new Error(response.error ?? "Missing local worktree");
    }
    const workspace = response.workspace;
    const cwd = workspace.workspaceDirectory;
    await writeFile(path.join(cwd, "feature.txt"), "local merge fixture\n");
    git(cwd, "add", "feature.txt");
    git(cwd, "commit", "-m", "Add local feature");
    const branch = git(cwd, "branch", "--show-current");
    const sha = git(cwd, "rev-parse", "HEAD");
    git(cwd, "push", "-u", "origin", branch);
    git(repo.path, "merge", "--no-ff", "-m", "Merge local feature", branch);
    git(repo.path, "push", "origin", "main");
    expect(git(repo.path, "rev-parse", "origin/main^2")).toBe(sha);
    git(cwd, "switch", "--detach", sha);
    git(repo.path, "remote", "set-url", "origin", "https://github.com/paseo-e2e-fixture/pr-pane.git");
    const forge = path.join(repo.path, ".git", "forge-fixture.json");
    const setForge = (state: "open" | "merged") => writeFile(forge, JSON.stringify({
      state, branch, sha, number: 26, title: "Local feature",
    }));
    await setForge("merged");
    const refresh = async () => expect(await client.checkoutRefresh(cwd)).toMatchObject({ success: true });
    const isActive = async () =>
      (await client.fetchWorkspaces()).entries.some((entry) => entry.id === workspace.id);
    await refresh();
    expect(await isActive()).toBe(true);

    await client.patchDaemonConfig({ autoArchiveAfterMerge: true });
    expect((await client.getDaemonConfig()).config.autoArchiveAfterMerge).toBe(true);
    await setForge("open");
    await refresh();
    expect(await isActive()).toBe(true);
    await setForge("merged");
    const pending = await seed.createAgent({
      provider: "mock", model: "e2e-fast-stream", modeId: "load-test",
      cwd, workspaceId: workspace.id, title: "Agent waiting for approval",
      initialPrompt: "Emit synthetic plan approval.",
    });
    await expect.poll(async () => (
      await seed.fetchAgent({ agentId: pending.id })
    )?.agent.pendingPermissions.length).toBe(1);
    await refresh();
    expect(await isActive()).toBe(true);
    await seed.cancelAgent(pending.id);
    await seed.waitForFinish(pending.id, 15_000);

    const dirty = path.join(cwd, "unsaved-note.txt");
    await writeFile(dirty, "do not archive yet\n");
    await refresh();
    expect(await isActive()).toBe(true);
    expect(await readFile(dirty, "utf8")).toBe("do not archive yet\n");
    await unlink(dirty);

    await expect.poll(isActive, { timeout: 50_000 }).toBe(false);
    await expect.poll(() => existsSync(cwd)).toBe(false);
    const archivedAgent = await seed.fetchAgent({ agentId: pending.id });
    expect(archivedAgent?.agent.archivedAt).toEqual(expect.any(String));

    await gotoAppShell(page);
    await waitForSidebarHydration(page);
    await openArchivedWorkspaceFromSidebar(page, workspace.id);
    const recovery = page.getByTestId("workspace-recovery-action");
    await expect(recovery).toContainText("Unarchive");
    await recovery.click();
    await waitForWorkspaceInSidebar(page, { serverId: getServerId(), workspaceId: workspace.id });
    expect(await readFile(path.join(cwd, "feature.txt"), "utf8")).toBe("local merge fixture\n");
    expect((await seed.fetchAgent({ agentId: pending.id }))?.agent.archivedAt).toBeFalsy();
    await refresh();
    expect(await isActive()).toBe(true);
    expect(existsSync(cwd)).toBe(true);
  } finally {
    await client.patchDaemonConfig({ autoArchiveAfterMerge: false }).catch(() => undefined);
    await Promise.allSettled([client.close(), seed.close()]);
    await repo.cleanup();
  }
});
