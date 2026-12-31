import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { createTempGitRepo } from "../support/helpers/workspace";

for (const width of [1440, 390]) {
  metroTest(`swarm dispatch, blocked review and override at ${width}px`, async ({ page }) => {
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
      "Requires the isolated mock provider and Rust host");
    metroTest.setTimeout(120_000);
    await page.setViewportSize({ width, height: 900 });
    const daemon = await startIsolatedHostDaemon("Swarm fixture");
    const repo = await createTempGitRepo("swarm-browser-");
    const client = await connectDaemonClient<DaemonClient>({ port: daemon.port, clientIdPrefix: "swarm-observer" });
    const route = await startLoopbackDaemonRoute(daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
    try {
      const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
      if (!workspace) throw new Error("Missing swarm workspace");
      const agent = await client.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Inspector",
      });
      const other = await client.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Review partner",
      });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(record => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, buildSeededHost({ serverId: daemon.serverId, endpoint: route.endpoint, label: "Fixture", nowIso: new Date().toISOString() }));
      await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
      await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await page.getByTestId("workspace-header-swarms").click();
      const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const button = (name: string) => panel.getByRole("button", { name, exact: true });
      const field = (name: string) => panel.getByRole("textbox", { name, exact: true });
      await field("Provider budget").fill("0");
      await button("Automatic approval through R0").click();
      await expect(panel.getByText(/Eligible R1 analysis and review steps/)).toBeVisible();
      await button("Automatic approval through R2").click();
      await button("Remove 3. Run verification").click();
      await button("Remove 2. Implement changes").click();
      await button("Node settings for 1. Analyze task").click();
      await button("Assign Inspector to 1. Analyze task").click();
      await field("Work instructions for 1. Analyze task").fill("Summarize the test input");
      await button("Create visual DAG").click();
      await expect(button("Run")).toBeDisabled();
      await button("Allow provider mock").click();
      await expect(button("Allow parent review")).toHaveAttribute("aria-pressed", "false");
      await expect(panel.getByText(/This workflow already approves R0 and R1 automatically/)).toBeVisible();
      await button("Allow parent review").click();
      await expect(button("Turn off parent review")).toHaveAttribute("aria-pressed", "true");
      await button("Allow network").click();
      await expect(button("Allow parent review")).toBeDisabled();
      await button("Block network").click();
      await button("Allow parent review").click();
      await expect(button("Allow this host")).toHaveAttribute("aria-pressed", "false");
      await button("Allow this host").click();
      await expect(button("Remove this host")).toHaveAttribute("aria-pressed", "true");
      await expect(panel.getByText(/Revision 2 will apply to future runs/)).toBeVisible();
      await button("Save policy").click();
      await expect(button("Run")).toBeEnabled();
      await button("Run").click();
      await button("Pause").click();
      await expect(button("Remove this host")).toBeDisabled();
      await expect(button("Turn off parent review")).toBeDisabled();
      await expect(button("Dispatch Analyze task")).toHaveCount(0);
      await button("Resume").click();
      await button("Reassign Analyze task").click();
      await button("Choose Review partner for reassignment").click();
      await expect(button("Confirm reassignment")).toBeDisabled();
      await expect(button("Dispatch Analyze task")).toBeDisabled();
      await field("Reassignment reason").fill("Inspector is busy with a different task");
      await button("Confirm reassignment").click();
      await expect(button("Send handoff to Review partner")).toBeVisible();
      await expect(button("Send handoff to Inspector")).toHaveCount(0);
      await button("Dispatch Analyze task").click();
      await expect(panel.getByText("waiting evidence", { exact: true })).toBeVisible({ timeout: 30_000 });
      await button("Review evidence for Analyze task").click();
      await button("Submit artifact for Analyze task").click();
      await field("Artifact title").fill("Inspected output");
      await field("Artifact content").fill("Observed the synthetic response.");
      await button("Save artifact").click();
      await button("summary: Inspected output").click();
      await expect(panel.getByText("Observed the synthetic response.", { exact: true })).toBeVisible();
      for (const rubric of ["Reference check", "Source scope"]) {
        await button("Record evaluation for Analyze task").click();
        await field("Evaluation rubric").fill(rubric);
        await field("Evaluation reason").fill("Fixture intentionally blocked");
        await button("Fail and block").click();
        await expect(panel.getByText(rubric + ": Blocking", { exact: true })).toBeVisible();
      }
      for (const rubric of ["Reference check", "Source scope"]) {
        await button("Override " + rubric).click();
        const record = button("Record override for " + rubric);
        await expect(record).toBeDisabled();
        await field("Override reason for " + rubric).fill("Independently verified " + rubric);
        await record.click();
        await expect(panel.getByText(rubric + ": Overridden", { exact: true })).toBeVisible();
        if (rubric === "Reference check") {
          await expect(panel.getByText("Source scope: Blocking", { exact: true })).toBeVisible();
          await expect(panel.getByText("waiting evidence", { exact: true })).toBeVisible();
        }
      }
      const { swarms } = await client.listSwarms(workspace.id);
      expect(swarms).toHaveLength(1);
      const result = await client.inspectSwarm(swarms[0].id);
      expect(swarms[0].nodes[0].agentId).toBe(agent.id);
      expect(result.swarm.nodes[0].agentId).toBe(other.id);
      expect(result.runs).toMatchObject([{ status: "completed", spentCents: 0 }]);
      expect(result.attempts).toMatchObject([{ attempt: 1, status: "completed" }]);
      expect(result.evaluations).toHaveLength(2);
      for (const review of result.evaluations) {
        expect(review).toMatchObject({ passed: false, blocking: true, overridden: true });
      }
      expect(result.artifacts[0].digest).toMatch(/^sha256:[a-f0-9]{64}$/);
      expect(result.policyRevision).toBe(2);
      expect(result.policy.allowParentReview).toBe(true);
      expect(result.policy.hostAllowlist).toEqual([daemon.serverId]);
      await button("Close swarm panel").click();
    } finally {
      try { await route.close(); await client.close(); await daemon.close(); }
      finally { await repo.cleanup(); }
    }
  });
}
