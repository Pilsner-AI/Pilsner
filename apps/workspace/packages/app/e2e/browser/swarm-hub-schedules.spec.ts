import { randomUUID } from "node:crypto";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { startResearchHub } from "../support/helpers/research-hub";
import { createTempGitRepo } from "../support/helpers/workspace";
import { buildSchedulesRoute } from "../../src/utils/host-routes";

for (const width of [390, 1440]) {
  metroTest(`admits a reviewed Hub Swarm request without dispatching its R3 step at ${width}px`, async ({ page }, info) => {
    const binary = process.env.PILSNER_E2E_BINARY;
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary,
      "Requires a loopback Rust host, registered worker, and Hub");
    metroTest.setTimeout(150_000);
    const cleanup: (() => Promise<void>)[] = [];
    try {
      const daemon = await startIsolatedHostDaemon("Swarm Hub owner", { password: randomUUID() });
      cleanup.push(() => daemon.close());
      const repo = await createTempGitRepo("swarm-hub-schedule-");
      cleanup.push(() => repo.cleanup());
      const client = await connectDaemonClient<DaemonClient>({
        port: daemon.port, clientIdPrefix: "hub-swarm-schedule-fixture",
      });
      cleanup.push(() => client.close());
      const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
      if (!workspace) throw new Error("Missing fixture workspace");
      const hub = await startResearchHub(binary!, daemon.paseoHome, workspace.id);
      cleanup.push(() => hub.close());
      const agent = await client.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Hub Swarm fixture owner",
      });
      const title = "Hub reviewed Swarm";
      const nodeTitle = "Review the restricted fixture";
      const name = "review-swarm";
      const now = new Date().toISOString();
      const { swarm } = await client.createSwarm({
        id: `swarm_${randomUUID()}`, workspaceId: workspace.id, ownerId: "local-owner", title,
        budget: { wallClockSeconds: 300, providerBudgetCents: 0, maxParallel: 1, maxChildren: 1, maxDepth: 1 },
        autoApproveThrough: 0, evaluatorRequired: false, createdAt: now, updatedAt: now,
        nodes: [{
          id: "restricted-fixture", title: nodeTitle, kind: "analysis", topology: "local",
          riskClass: "r3", maxAttempts: 1, dependsOn: [], requiredArtifacts: [],
        }],
      });
      const inspect = () => client.inspectSwarm(swarm.id);
      const initial = await inspect();
      const updated = await client.updateSwarmPolicy({
        swarmId: swarm.id, expectedPolicyRevision: initial.policyRevision,
        policy: { ...initial.policy, requireTwoPersonR3: true },
      });
      expect(updated.policy.requireTwoPersonR3).toBe(true);
      const frozen = await inspect();
      if (!frozen.policyRevision || !frozen.scheduleDefinitionDigest) throw new Error("Missing saved Swarm scope");
      const scheduled = await client.scheduleCreate({
        name: title, cadence: { type: "every", everyMs: 86_400_000 }, maxRuns: 2, expiresIn: "2d",
        target: {
          type: "swarm", swarmId: swarm.id, workspaceId: workspace.id, targetHostId: daemon.serverId,
          policyRevision: frozen.policyRevision, definitionDigest: frozen.scheduleDefinitionDigest,
        },
      });
      if (!scheduled.schedule) throw new Error(scheduled.error ?? "Missing saved Swarm schedule");
      const id = scheduled.schedule.id;
      const logs = async () => (await client.scheduleLogs({ id })).runs;
      const route = await startLoopbackDaemonRoute(daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
      cleanup.push(() => route.close());
      const record = buildSeededHost({
        serverId: daemon.serverId, endpoint: route.endpoint, label: "Swarm Hub owner", nowIso: now,
      });
      await page.setViewportSize({ width, height: 920 });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(host => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([host]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, record);
      await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
      await page.goto(buildSchedulesRoute());
      await page.getByTestId("schedule-row-" + id).click();
      const ownerButton = (name: string) => page.getByRole("button", { name, exact: true });
      await ownerButton("Refresh Hub status").click();
      await expect(page.getByText("Pickup disabled", { exact: true })).toBeVisible();
      let clipboard = "";
      await page.exposeFunction("recordSwarmHubTarget", (text: string) => { clipboard = text; });
      await page.evaluate(() => {
        const fixture = window as unknown as { recordSwarmHubTarget: (text: string) => Promise<void> };
        Object.defineProperty(navigator, "clipboard", {
          configurable: true, value: { writeText: fixture.recordSwarmHubTarget },
        });
      });
      await ownerButton("Copy Swarm Hub target").click();
      const prefix = "pilsner-swarm-v1:";
      await expect.poll(() => clipboard).toMatch(/^pilsner-swarm-v1:/);
      expect(JSON.parse(clipboard.slice(prefix.length))).toEqual({
        hubOrigin: hub.origin, workerId: hub.worker, scheduleId: id, workspaceId: workspace.id,
        swarmId: swarm.id, targetHostId: daemon.serverId, policyRevision: frozen.policyRevision,
        definitionDigest: frozen.scheduleDefinitionDigest,
      });

      const consolePage = await page.context().newPage();
      cleanup.push(() => consolePage.close());
      await consolePage.setViewportSize({ width, height: 920 });
      await hub.open(consolePage);
      const hubButton = (name: string) => consolePage.getByRole("button", { name, exact: true });
      await consolePage.getByText("New Swarm trigger", { exact: true }).click();
      await consolePage.getByLabel("Saved Swarm Hub target").fill(clipboard);
      await hubButton("Fill Swarm target fields").click();
      await consolePage.getByLabel("Swarm trigger name").fill(name);
      await hubButton("Review Swarm trigger").click();
      const scope = consolePage.locator("#swarm-trigger-facts");
      for (const value of [hub.worker, id, swarm.id, frozen.scheduleDefinitionDigest]) {
        await expect(scope.getByText(value, { exact: true })).toBeVisible();
      }
      await hubButton("Publish Swarm trigger").click();
      await expect(consolePage.getByText("Swarm trigger published as revision 1.")).toBeVisible();
      await consolePage.getByLabel("Existing Swarm triggers").selectOption(name);
      expect(await logs()).toEqual([]);
      expect((await inspect()).runs).toEqual([]);

      const enterBinding = async () => {
        await page.getByRole("textbox", { name: "Exact Hub trigger name" }).fill(name);
        await page.getByRole("textbox", { name: "Exact Hub trigger revision" }).fill("1");
      };
      await ownerButton("Review enable pickup").click();
      await expect(ownerButton("Enable Hub Swarm pickup")).toBeDisabled();
      await page.getByRole("textbox", { name: "Exact Hub trigger name" }).fill(name);
      await expect(ownerButton("Enable Hub Swarm pickup")).toBeDisabled();
      await enterBinding();
      await ownerButton("Enable Hub Swarm pickup").scrollIntoViewIfNeeded();
      await page.screenshot({ path: info.outputPath("swarm-hub-owner-review.png") });
      await ownerButton("Enable Hub Swarm pickup").click();
      await expect(page.getByText("Hub pickup enabled for this Swarm schedule.")).toBeVisible();
      expect(await logs()).toEqual([]);

      await hubButton("Review one Swarm request").click();
      const dispatch = consolePage.locator("#swarm-run-scope");
      await expect(dispatch.getByText(swarm.id, { exact: true })).toBeVisible();
      await expect(dispatch.getByText(id, { exact: true })).toBeVisible();
      expect(await logs()).toEqual([]);
      await hubButton("Queue Swarm request").click();
      const receipt = consolePage.locator("#swarm-run-status");
      await expect(receipt).toContainText("Swarm request queued in Hub. Hub run:");
      const hubRunId = (await receipt.innerText()).match(/Hub run: ([a-f0-9-]+)/)?.[1];
      if (!hubRunId) throw new Error("Missing Hub run receipt");
      await expect.poll(logs, { timeout: 40_000 }).toMatchObject([{ status: "succeeded", agentId: null }]);
      const [invocation] = await logs();
      if (!invocation.swarmRunId) throw new Error("Missing admitted Swarm run");
      const swarmRunId = invocation.swarmRunId;
      await consolePage.locator("#refresh-activity").click();
      await hubButton(`Review run ${name} ${hubRunId}`).click();
      await expect(consolePage.locator("#run-detail-fields")).toContainText("Host admission only.");
      await expect(consolePage.locator("#run-detail-fields").getByText(swarmRunId, { exact: true })).toBeVisible();
      await expect.poll(inspect).toMatchObject({
        runs: [{ id: swarmRunId, activeChildren: 0, spentCents: 0 }],
        attempts: [{ runId: swarmRunId, nodeId: "restricted-fixture", status: "waiting_approval" }],
        approvals: [{ runId: swarmRunId, nodeId: "restricted-fixture", riskClass: "r3", status: "pending" }],
      });
      expect((await inspect()).attempts[0].startedAt ?? null).toBeNull();
      expect((await inspect()).attempts[0].agentId ?? null).toBeNull();
      await ownerButton("Refresh Hub status").click();
      await expect(page.getByText("Last Hub run: " + hubRunId, { exact: true })).toBeVisible();
      await expect(page.getByText("Runs used: 1 of 2", { exact: true })).toBeVisible();
      await ownerButton("Refresh logs").click();
      await expect(page.getByText("Swarm run: " + swarmRunId, { exact: true })).toBeVisible();

      await ownerButton("Review disable pickup").click();
      await expect(ownerButton("Disable Hub Swarm pickup")).toBeDisabled();
      await enterBinding();
      await ownerButton("Disable Hub Swarm pickup").click();
      await expect(page.getByText("Hub pickup disabled for this Swarm schedule.")).toBeVisible();
      expect(await logs()).toHaveLength(1);
      expect((await client.scheduleList()).schedules).toMatchObject([{ id, status: "active" }]);

      await page.goto("/needs-you");
      const inbox = page.getByTestId("needs-you-group-" + daemon.serverId);
      await inbox.getByRole("button", { name: /Awaiting approval, Hub reviewed Swarm/i }).click();
      const approval = page.getByRole("dialog").filter({ hasText: "Review Swarm approvals" });
      await expect(approval.getByRole("heading", { name: "Dispatch approval: " + nodeTitle })).toBeVisible();
      await expect(approval.getByText(/An independent reviewer must decide/)).toBeVisible();
      await expect(approval.getByRole("button", { name: /^(Approve|Reject) / })).toHaveCount(0);
      await page.screenshot({ path: info.outputPath("swarm-hub-independent-approval.png") });
    } finally {
      for (const close of cleanup.reverse()) await close();
    }
  });
}
