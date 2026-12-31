import { randomUUID } from "node:crypto";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { createTempGitRepo } from "../support/helpers/workspace";
import { buildSchedulesRoute } from "../../src/utils/host-routes";

metroTest.use({ actionTimeout: 15_000 });

for (const width of [390, 1440]) {
  metroTest(`reviews and manages a frozen Swarm schedule on its real host at ${width}px`, async ({ page, baseURL }, info) => {
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
      "Requires an isolated Rust host and loopback browser route");
    metroTest.setTimeout(180_000);
    const cleanup: (() => Promise<void>)[] = [];
    try {
      const title = "Bounded local Swarm";
      const daemon = await startIsolatedHostDaemon("Swarm schedule owner", { password: randomUUID() });
      cleanup.push(() => daemon.close());
      const repo = await createTempGitRepo("swarm-schedule-");
      cleanup.push(() => repo.cleanup());
      const client = await connectDaemonClient<DaemonClient>({
        port: daemon.port, clientIdPrefix: "swarm-schedules-fixture",
      });
      cleanup.push(() => client.close());
      const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
      if (!workspace) throw new Error("Missing fixture workspace");
      const agent = await client.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Schedule fixture workspace",
      });
      const now = new Date().toISOString();
      const { swarm } = await client.createSwarm({
        id: `swarm_${randomUUID()}`, workspaceId: workspace.id, ownerId: "local-owner", title,
        budget: { wallClockSeconds: 300, providerBudgetCents: 0, maxParallel: 1, maxChildren: 1, maxDepth: 1 },
        autoApproveThrough: 0, evaluatorRequired: false, createdAt: now, updatedAt: now,
        nodes: [{
          id: "inspect-input", title: "Inspect committed input", kind: "analysis", topology: "local",
          riskClass: "r0", maxAttempts: 1, dependsOn: [], requiredArtifacts: [],
        }],
      });
      const inspect = () => client.inspectSwarm(swarm.id);
      const schedules = async () => (await client.scheduleList()).schedules;
      const initial = await inspect();
      if (!initial.policyRevision || !("scheduleDefinitionDigest" in initial) ||
          typeof initial.scheduleDefinitionDigest !== "string") {
        throw new Error("Fixture did not expose a frozen Swarm schedule scope");
      }
      const digest = initial.scheduleDefinitionDigest;
      expect(digest).toMatch(/^[a-f0-9]{64}$/);
      expect(initial.runs).toEqual([]);
      const route = await startLoopbackDaemonRoute(daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
      cleanup.push(() => route.close());
      const record = buildSeededHost({
        serverId: daemon.serverId, endpoint: route.endpoint, label: "Swarm schedule owner", nowIso: now,
      });
      await page.setViewportSize({ width, height: 920 });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(host => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([host]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, record);
      const agentRoute = new URL(buildAgentRoute(workspace.id, agent.id, daemon.serverId), baseURL!).toString();
      const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const button = (name: string) => panel.getByRole("button", { name, exact: true });
      const consent = panel.getByRole("checkbox", { name: "Confirm frozen Swarm schedule" });
      const create = button("Create Swarm schedule");
      const openSwarms = async () => {
        await page.goto(agentRoute);
        await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
        await page.getByTestId("workspace-header-swarms").click();
      };
      await openSwarms();
      await button("Schedule Swarm").click();
      await expect(panel.getByText("Workflow: " + title, { exact: true })).toBeVisible();
      await expect(panel.getByText(/^Host: /)).toContainText(daemon.serverId);
      await expect(panel.getByText("Workspace: " + workspace.id, { exact: true })).toBeVisible();
      await expect(panel.getByText("Policy revision: " + initial.policyRevision, { exact: true })).toBeVisible();
      await expect(panel.getByText("Definition: " + digest, { exact: true })).toBeVisible();
      await expect(panel.getByText(/Steps still need dispatch, approvals, and review/)).toBeVisible();
      await expect(consent).not.toBeChecked();
      await expect(create).toBeDisabled();
      const count = panel.getByRole("textbox", { name: "Swarm run limit", exact: true });
      const duration = panel.getByRole("textbox", { name: "Swarm schedule duration", exact: true });
      for (const [field, invalid, valid] of [[count, ["0", "33"], "3"], [duration, ["0", "31"], "2"]] as const) {
        for (const value of invalid) {
          await field.fill(value);
          await expect(consent).toBeDisabled();
          await expect(create).toBeDisabled();
        }
        await field.fill(valid);
      }
      await consent.click();
      await expect(create).toBeEnabled();
      await button("Daily").click();
      await expect(consent).not.toBeChecked();
      await duration.fill("1");
      await expect(consent).toBeDisabled();
      await duration.fill("2");
      await expect(create).toBeDisabled();
      expect(await schedules()).toEqual([]);
      expect((await inspect()).runs).toEqual([]);
      await consent.click();
      await create.scrollIntoViewIfNeeded();
      const bounds = await create.boundingBox();
      expect(bounds && bounds.x >= 0 && bounds.x + bounds.width <= width).toBe(true);
      await page.screenshot({ path: info.outputPath("frozen-swarm-schedule-review.png") });
      await create.click();
      await expect(create).toHaveCount(0);
      await expect.poll(schedules).toMatchObject([{
        name: title, status: "active", maxRuns: 3, cadence: { type: "every", everyMs: 86_400_000 },
        target: {
          type: "swarm", swarmId: swarm.id, workspaceId: workspace.id, targetHostId: daemon.serverId,
          policyRevision: initial.policyRevision, definitionDigest: digest,
        },
      }]);
      const [schedule] = await schedules();
      const { id } = schedule;
      const expiry = Date.parse(schedule.expiresAt ?? "");
      expect(expiry - Date.parse(schedule.createdAt)).toBeGreaterThan(2 * 86_400_000 - 60_000);
      expect(expiry - Date.parse(schedule.createdAt)).toBeLessThan(2 * 86_400_000 + 60_000);
      const logs = async () => (await client.scheduleLogs({ id })).runs;
      expect(await logs()).toEqual([]);
      expect((await inspect()).runs).toEqual([]);

      await button("Close swarm panel").click();
      await page.goto(buildSchedulesRoute());
      const row = page.getByRole("button", { name: "View swarm schedule " + title, exact: true });
      await expect(row).toBeVisible();
      const action = async (name: string) => {
        await row.hover();
        await page.getByTestId("schedule-kebab-" + id).click();
        await page.getByTestId(`schedule-menu-${name}-${id}`).click();
      };
      const status = async () => (await schedules()).find(item => item.id === id)?.status;
      await action("pause");
      await expect.poll(status).toBe("paused");
      await action("resume");
      await expect.poll(status).toBe("active");
      expect(await logs()).toEqual([]);
      await action("run");
      await expect.poll(logs).toMatchObject([{ status: "succeeded", agentId: null }]);
      const [invocation] = await logs();
      if (!("swarmRunId" in invocation) || typeof invocation.swarmRunId !== "string") {
        throw new Error("Invocation did not identify its Swarm run");
      }
      const runId = invocation.swarmRunId;
      await expect.poll(async () => (await inspect()).runs).toMatchObject([
        { id: runId, swarmId: swarm.id, activeChildren: 0, spentCents: 0 },
      ]);
      await row.click();
      await expect(page.getByText("Invocation log", { exact: true })).toBeVisible();
      await expect(page.getByText("Swarm run: " + runId, { exact: true })).toBeVisible();
      await expect(page.getByText("Swarm run queued", { exact: true })).toBeVisible();
      const previousEntry = await page.getByText("Swarm run: " + runId, { exact: true }).elementHandle();
      await page.getByRole("button", { name: "Refresh logs", exact: true }).click();
      await previousEntry!.waitForElementState("hidden");
      const refreshed = page.getByText("Swarm run: " + runId, { exact: true });
      await refreshed.scrollIntoViewIfNeeded();
      await expect(refreshed).toBeInViewport();
      await page.screenshot({ path: info.outputPath("swarm-schedule-invocation.png") });

      await openSwarms();
      await button("Cancel run").click();
      await button("Confirm cancellation").click();
      await expect.poll(async () => (await inspect()).runs[0]?.status).toBe("canceled");
      await button("Schedule Swarm").click();
      await consent.click();
      await expect(create).toBeEnabled();
      const { policy, policyRevision } = await inspect();
      const updated = await client.updateSwarmPolicy({
        swarmId: swarm.id, expectedPolicyRevision: policyRevision,
        policy: { ...policy, requireTwoPersonR3: !policy.requireTwoPersonR3 },
      });
      expect(updated.policyRevision).toBeGreaterThan(initial.policyRevision);
      await expect(create).toHaveCount(0);
      await button("Schedule Swarm").click();
      await expect(panel.getByText("Policy revision: " + updated.policyRevision, { exact: true })).toBeVisible();
      await expect(consent).not.toBeChecked();
      await expect(create).toBeDisabled();
      expect((await schedules()).map(item => item.id)).toEqual([id]);

      await button("Close swarm panel").click();
      await page.goto(buildSchedulesRoute());
      await action("run");
      await expect(page.getByRole("alert").filter({ hasText: /policy|scope|revision|changed/i })).toBeVisible();
      expect(await logs()).toMatchObject([{ id: invocation.id, swarmRunId: runId, status: "succeeded" }]);
      expect((await inspect()).runs).toMatchObject([{ id: runId, status: "canceled" }]);
      const confirmation = page.waitForEvent("dialog").then(async dialog => {
        const message = dialog.message();
        await dialog.accept();
        expect(message).toContain(`Delete "${title}"?`);
      });
      await Promise.all([action("delete"), confirmation]);
      await expect.poll(schedules).toEqual([]);
      await expect(row).toHaveCount(0);
    } finally {
      for (const close of cleanup.reverse()) await close();
    }
  });
}
