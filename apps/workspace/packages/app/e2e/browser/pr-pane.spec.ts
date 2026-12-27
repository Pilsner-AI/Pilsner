import { execFileSync } from "node:child_process";
import { writeFile } from "node:fs/promises";
import path from "node:path";
import { expect, test } from "../support/fixtures";
import {
  openPrPane,
  expectPrPaneTitle,
  expectPrPaneState,
  expectPrPaneChecks,
  expectPrPaneActivity,
} from "../support/helpers/pr-pane";
import { gotoWorkspace } from "../support/helpers/launcher";
import {
  hasGithubAuth,
  createTempGithubRepo,
  type PrSpec,
} from "../support/helpers/github-fixtures";
import {
  connectWorkspaceSetupClient,
  openProjectViaDaemon,
  type WorkspaceSetupDaemonClient,
} from "../support/helpers/workspace-setup";
import { createTempGitRepo } from "../support/helpers/workspace";
import { syntheticProviderHostConfig } from "../support/helpers/synthetic-provider-host";

const rust = Boolean(process.env.PILSNER_E2E_BINARY);
const GITHUB_AUTH = !rust && hasGithubAuth();
const specs: PrSpec[] = [
  { title: "Review selected start ref", state: "open" },
  { title: "Merged feature branch", state: "merged" },
  { title: "Closed without merge", state: "closed" },
  { title: "Work in progress", state: "draft" },
  {
    title: "PR with mixed checks",
    state: "open",
    checks: [
      { context: "build-1", state: "success" },
      { context: "build-2", state: "success" },
      { context: "deploy", state: "failure" },
      { context: "security", state: "pending" },
    ],
  },
  { title: "PR with reviews", state: "open", commentCount: 3 },
];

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

test.describe("PR pane", () => {
  test.describe.configure({ retries: rust ? 0 : 1 });

  let seedClient: WorkspaceSetupDaemonClient;
  const cleanup: Array<() => Promise<void>> = [];
  const workspaceByTitle = new Map<string, string>();

  test.beforeAll(async () => {
    if (!rust && !GITHUB_AUTH) return;

    seedClient = await connectWorkspaceSetupClient();
    const prs = [];
    if (rust) {
      for (const [index, spec] of specs.entries()) {
        const number = index + 1;
        const branch = `fixture-${number}`;
        const repo = await createTempGitRepo("pr-pane-", {
          branches: [branch],
          originUrl: "https://github.com/paseo-e2e-fixture/pr-pane.git",
        });
        cleanup.push(repo.cleanup);
        execFileSync("/usr/bin/git", ["switch", branch], { cwd: repo.path, stdio: "ignore" });
        await writeFile(
          path.join(repo.path, ".git", "forge-fixture.json"),
          JSON.stringify({ ...spec, number, branch, sha: repo.branchHeads[branch] }),
        );
        prs.push({ title: spec.title, localPath: repo.path });
      }
    } else {
      const repoFixture = await createTempGithubRepo({ category: "pr-pane", prs: specs });
      cleanup.push(repoFixture.cleanup);
      prs.push(...repoFixture.prs);
    }
    for (const pr of prs) {
      const workspace = await openProjectViaDaemon(seedClient, pr.localPath);
      workspaceByTitle.set(pr.title, workspace.id);
    }
  });

  test.afterAll(async () => {
    await seedClient?.close().catch(() => undefined);
    for (const dispose of cleanup.splice(0).reverse()) {
      await dispose().catch(() => undefined);
    }
  });

  test.beforeEach(async () => {
    test.skip(!rust && !GITHUB_AUTH, "Requires GitHub authentication (gh auth login)");
    test.setTimeout(60_000);
  });

  test("renders an open PR with title, state, and repo line", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("Review selected start ref")!);
    await openPrPane(page);

    await expectPrPaneTitle(page, "Review selected start ref");
    await expectPrPaneState(page, "open");
    if (rust) {
      await expect(page.getByText("paseo-e2e-fixture/pr-pane", { exact: true }).last()).toBeVisible();
    }
  });

  test("renders merged state label and icon", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("Merged feature branch")!);
    await openPrPane(page);

    await expectPrPaneState(page, "merged");
    await expectPrPaneTitle(page, "Merged feature branch");
  });

  test("renders closed state label and icon", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("Closed without merge")!);
    await openPrPane(page);

    await expectPrPaneState(page, "closed");
    await expectPrPaneTitle(page, "Closed without merge");
  });

  test("renders draft state label and icon", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("Work in progress")!);
    await openPrPane(page);

    await expectPrPaneState(page, "draft");
    await expectPrPaneTitle(page, "Work in progress");
  });

  test("renders seeded checks in their success, failure, and pending groups", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("PR with mixed checks")!);
    await openPrPane(page);

    await expectPrPaneChecks(page, {
      success: ["build-1", "build-2"],
      failure: ["deploy"],
      pending: ["security"],
    });
  });

  test("renders every seeded activity comment", async ({ page }) => {
    await gotoWorkspace(page, workspaceByTitle.get("PR with reviews")!);
    await openPrPane(page);

    await expectPrPaneActivity(page, ["Test comment 1", "Test comment 2", "Test comment 3"]);
  });
});
