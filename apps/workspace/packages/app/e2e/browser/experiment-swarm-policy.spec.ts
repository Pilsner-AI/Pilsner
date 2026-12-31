import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { createTempGitRepo } from "../support/helpers/workspace";

for (const width of [390, 1440]) {
  metroTest(`creates a local measurement swarm and manages paired queueing and drafts at ${width}px`, async ({ page }) => {
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
      "Requires a disposable authenticated Rust host");
    metroTest.setTimeout(120_000);
    await page.setViewportSize({ width, height: 920 });

    const repo = await createTempGitRepo("experiment-swarm-policy-");
    let daemon: Awaited<ReturnType<typeof startIsolatedHostDaemon>> | undefined;
    let client: DaemonClient | undefined;
    let route: Awaited<ReturnType<typeof startLoopbackDaemonRoute>> | undefined;
    try {
      const host = daemon = await startIsolatedHostDaemon("Measurement policy host");
      const wire = client = await connectDaemonClient<DaemonClient>({
        port: host.port, clientIdPrefix: "measurement-policy-observer",
      });
      route = await startLoopbackDaemonRoute(host.port, "http://localhost:" + process.env.E2E_METRO_PORT);
      const { workspace } = await wire.createWorkspace({ source: { kind: "directory", path: repo.path } });
      if (!workspace) throw new Error("Missing measurement workspace");
      const observer = await wire.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Workspace route fixture",
      });

      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(record => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, buildSeededHost({
        serverId: host.serverId, endpoint: route.endpoint, label: "Measurement policy host",
        nowIso: new Date().toISOString(),
      }));
      await page.goto(buildAgentRoute(workspace.id, observer.id, host.serverId));
      const menu = page.getByTestId("workspace-header-menu-trigger").filter({ visible: true });
      await menu.click();
      await page.getByTestId("workspace-header-experiments").click();
      const button = (name: string) => page.getByRole("button", { name, exact: true });
      const field = (name: string) => page.getByRole("textbox", { name, exact: true });
      const title = "Measure fixture source bytes";
      await field("Experiment title").fill(title);
      await field("Experiment objective").fill("Measure the committed README size");
      await field("Committed input paths (one per line)").fill("README.md");
      await button("Create experiment").click();
      await button("Create swarm from this experiment").click();
      await expect(page.getByText(/Created .+\./)).toBeVisible();

      const { experiments } = await wire.listExperiments(workspace.id);
      expect(experiments).toHaveLength(1);
      const [experiment] = experiments;
      expect(experiment).toMatchObject({
        title, workspaceId: workspace.id, ownerId: "local-owner", topology: "local",
        targetHostId: host.serverId, allowedPaths: ["README.md"],
        evaluator: { command: "pilsner:source-bytes" },
      });
      expect(experiment.sweep).toBeUndefined();

      const { swarms } = await wire.listSwarms(workspace.id);
      expect(swarms).toHaveLength(1);
      const [swarm] = swarms;
      await expect(page.getByText("Created " + swarm.title + ".", { exact: false })).toBeVisible();
      expect(swarm).toMatchObject({
        workspaceId: workspace.id, ownerId: "local-owner", budget: { providerBudgetCents: 0 },
      });
      expect(swarm.nodes).toHaveLength(1);
      const [node] = swarm.nodes;
      expect(node).toMatchObject({
        kind: "experiment", topology: "local", experimentId: experiment.id, hostId: host.serverId,
        dependsOn: [],
      });
      expect(node.agentId).toBeUndefined();
      expect(node.provider).toBeUndefined();
      const before = await wire.inspectSwarm(swarm.id);
      expect(before.policy.allowPairedRunCreation ?? false).toBe(false);
      expect(before.policy.allowPairedDraftCreation ?? false).toBe(false);
      expect(before.policy.hostAllowlist).toEqual([]);
      expect(before.runs).toEqual([]);
      expect(before.attempts).toEqual([]);
      const initialRevision = before.policyRevision;
      expect(initialRevision).toBeDefined();

      await button("Close experiments").click();
      await menu.click();
      await page.getByTestId("workspace-header-swarms").click();
      const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const action = (name: string) => panel.getByRole("button", { name, exact: true });
      await action("Allow this host").click();
      await action("Allow paired run creation").click();
      await action("Allow paired draft creation").click();
      await action("Save policy").click();
      const expectedPolicy = {
        hostAllowlist: [host.serverId], providerAllowlist: [], networkAllowed: false,
      };
      await expect.poll(() => wire.inspectSwarm(swarm.id)).toMatchObject({
        policyRevision: initialRevision! + 1,
        policy: { ...expectedPolicy, allowPairedRunCreation: true, allowPairedDraftCreation: true },
        runs: [], attempts: [],
      });
      await expect(action("Turn off paired run creation")).toBeEnabled();
      await action("Turn off paired run creation").click();
      await action("Turn off paired draft creation").click();
      await action("Save policy").click();
      await expect.poll(async () => {
        const current = await wire.inspectSwarm(swarm.id);
        return { ...current, enabled: !!current.policy.allowPairedRunCreation || !!current.policy.allowPairedDraftCreation };
      }).toMatchObject({
        policyRevision: initialRevision! + 2, enabled: false, policy: expectedPolicy, runs: [], attempts: [],
      });
      await expect(action("Allow paired run creation")).toBeEnabled();
      expect((await wire.listSwarms(workspace.id)).swarms).toHaveLength(1);
      expect((await wire.inspectExperiment(experiment.id)).runs).toEqual([]);
    } finally {
      try {
        await route?.close();
      } finally {
        try {
          await client?.close();
        } finally {
          try { await daemon?.close(); }
          finally { await repo.cleanup(); }
        }
      }
    }
  });
}
