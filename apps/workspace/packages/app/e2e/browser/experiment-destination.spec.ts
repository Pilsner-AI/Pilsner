import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { DaemonClient, DaemonClientConfig } from "@getpaseo/client/internal/daemon-client";
import type { Page } from "@playwright/test";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient, loadDaemonClientConstructor } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { createNodeWebSocketFactory } from "../support/helpers/node-ws-factory";
import { startSetupRelay } from "../support/helpers/onboarding";
import { createTempGitRepo } from "../support/helpers/workspace";
import { buildSchedulesRoute } from "../../src/utils/host-routes";
import { startResearchHub } from "../support/helpers/research-hub";

const fixturePassword = "disposable-experiment-observer-password";

async function startExperimentHost(label: string, relayEndpoint?: string) {
  const daemon = await startIsolatedHostDaemon(label, {
    password: fixturePassword,
    ...(relayEndpoint ? { mutableRelay: { enabled: true, endpoint: relayEndpoint } } : {}),
  });
  const repo = await createTempGitRepo(label.toLowerCase().replaceAll(" ", "-") + "-");
  const connect = () => connectDaemonClient<DaemonClient>({ port: daemon.port, clientIdPrefix: "experiment-observer" });
  const client = await connect();
  const result = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
  if (!result.workspace) throw new Error(result.error ?? "Missing fixture workspace");
  const route = await startLoopbackDaemonRoute(daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
  return {
    daemon, repo, client, connect, workspace: result.workspace, endpoint: route.endpoint,
    record: buildSeededHost({ serverId: daemon.serverId, endpoint: route.endpoint, label, nowIso: new Date().toISOString() }),
    async close() {
      try { await route.close(); await client.close(); await daemon.close(); }
      finally { await repo.cleanup(); }
    },
  };
}

async function openDestination(page: Page, label: string, workspace: string) {
  await openExperiments(page);
  await page.getByRole("button", { name: label, exact: true }).click();
  await page.getByRole("button", { name: workspace, exact: true }).click();
}

async function openExperiments(page: Page) {
  await page.getByTestId("workspace-header-menu-trigger").click();
  await page.getByTestId("workspace-header-experiments").click();
}

async function reviewSwarmTransfer(
  page: Page, host: Awaited<ReturnType<typeof startExperimentHost>>, transfer: string,
  experimentId: string, scheduleId: string, screenshot: string,
) {
  const { client, workspace, daemon } = host;
  const openSwarms = async () => {
    await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
    await page.getByTestId("workspace-header-swarms").click();
  };
  const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
  const button = (name: string) => panel.getByRole("button", { name, exact: true });
  const field = (name: string) => panel.getByRole("textbox", { name, exact: true });
  const logs = async () => (await client.scheduleLogs({ id: scheduleId })).runs;
  await openSwarms();
  await field("Swarm name").fill("Review a Hub measurement");
  await field("Provider budget").fill("0");
  await button("Remove 1. Analyze task").click();
  await button("Remove 1. Implement changes").click();
  await field("Node 1 name").fill("Local join");
  await field("Hub Research transfer").fill(transfer);
  await button("Review transfer").click();
  await expect(panel.getByText(scheduleId, { exact: true })).toBeVisible();
  await button("Add reviewed measurement").click();
  await button("Choose prerequisites for 1. Local join").click();
  await panel.getByRole("checkbox", { name: "2. Hub measurement: measure prerequisite for 1. Local join" }).click();
  await button("Create visual DAG").click();
  await expect(button("Allow Hub measurement host")).toBeEnabled();
  const [swarm] = (await client.listSwarms(workspace.id)).swarms;
  const [join, step] = swarm.nodes;
  expect(step).toMatchObject({ experimentId, hostId: daemon.serverId, topology: "hub",
    hubMeasurement: { scheduleId, workspaceId: workspace.id, trigger: "measure", revision: 1 } });
  expect(join.dependsOn).toEqual([step.id]);
  const attempts = async () => (await client.inspectSwarm(swarm.id)).attempts;
  await expect(button("Run")).toBeDisabled();
  await button("Allow Hub measurement host").click();
  await button("Save policy").click();
  await button("Run").click();
  await button("Review Hub dispatch for Hub measurement: measure").click();
  await expect(panel.getByText(step.hubMeasurement!.runId, { exact: true })).toBeVisible();
  expect(await logs()).toEqual([]);
  await page.screenshot({ path: screenshot });
  await button("Confirm Hub dispatch").click();
  await expect(panel.getByText(/Waiting for Research\. Keep in Research/)).toBeVisible();
  await expect.poll(async () => (await client.inspectExperiment(experimentId)).runs[0]?.status).toBe("paused");
  expect(await attempts()).toMatchObject([{ nodeId: step.id, status: "running" }]);
  await button("Close swarm panel").click();
  await page.goto("/needs-you");
  const inbox = page.getByTestId("needs-you-group-" + daemon.serverId);
  const researchRow = inbox.getByRole("button", { name: /Review experiment, Hub baseline/ });
  await researchRow.click();
  await expect(page.getByRole("button", { name: "Launch", exact: true })).toHaveCount(0);
  await expect(page.getByText("bytes: 12 (v1)", { exact: true })).toBeVisible();
  await page.getByRole("textbox", { name: "Review reason" }).fill("Reviewed the pinned README");
  await page.getByRole("button", { name: "Keep result", exact: true }).click();
  await expect(page.getByText("Measurement kept", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Close experiments" }).click();
  await expect.poll(attempts).toMatchObject([{ nodeId: step.id, status: "waiting_evidence" }]);
  const evidenceRow = inbox.getByRole("button", { name: /Review evidence, Review a Hub measurement/ });
  await expect(evidenceRow).toBeVisible();
  await expect(researchRow).toHaveCount(0);
  await page.screenshot({ path: screenshot.replace("dispatch.png", "inbox.png") });
  await evidenceRow.press("Enter");
  const review = page.getByRole("dialog").filter({ hasText: "Review Swarm evidence" });
  await expect(review.getByRole("button", { name: "Run", exact: true })).toHaveCount(0);
  await review.getByRole("button", { name: "Record evaluation for Hub measurement: measure" }).click();
  await review.getByRole("textbox", { name: "Evaluation rubric" }).fill("Confirm the exact committed byte count");
  await review.getByRole("textbox", { name: "Evaluation reason" }).fill("The measurement matches the pinned README");
  await review.getByRole("button", { name: "Pass evaluation", exact: true }).click();
  await expect.poll(attempts).toEqual(expect.arrayContaining([
    expect.objectContaining({ nodeId: step.id, status: "completed" }),
    expect.objectContaining({ nodeId: join.id, status: "queued" }),
  ]));
  const result = await client.inspectExperiment(experimentId);
  expect(result.runs).toMatchObject([{ status: "kept", attemptCount: 1 }]);
  expect(await logs()).toMatchObject([{ experimentRunId: result.runs[0].id, agentId: null }]);
  await review.getByRole("button", { name: "Close swarm panel" }).click();
  await expect(inbox.getByText("Nothing needs your response.")).toBeVisible();
  await expect(evidenceRow).toHaveCount(0);
}

async function captureCopy(page: Page) {
  let clipboard = "";
  await page.exposeFunction("captureFixtureCopy", (text: string) => { clipboard = text; });
  await page.evaluate(() => {
    const fixture = window as unknown as { captureFixtureCopy: (text: string) => Promise<void> };
    Object.defineProperty(navigator, "clipboard", {
      configurable: true, value: { writeText: fixture.captureFixtureCopy },
    });
  });
  return () => clipboard;
}

for (const [width, outcome] of [[390, "keep"], [1440, "restart"], [390, "cancel"], [1440, "revoke"]] as const) {
  metroTest(`dispatches a reserved Hub measurement to a paired owner at ${width}px: ${outcome}`, async ({ page, browser, baseURL }, info) => {
    const binary = process.env.PILSNER_E2E_BINARY;
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary,
      "Requires two isolated Rust hosts, a loopback relay, and Hub");
    metroTest.setTimeout(180_000);
    const sourceLabel = "Swarm owner";
    const destinationLabel = "Research owner";
    const title = "Paired Hub baseline";
    const nodeTitle = "Hub measurement: measure";
    const cleanup: (() => Promise<void>)[] = [];
    try {
      const relay = await startSetupRelay(binary!);
      cleanup.push(() => relay.stop());
      const source = await startExperimentHost(sourceLabel);
      cleanup.push(() => source.close());
      const destination = await startExperimentHost(destinationLabel, relay.endpoint);
      cleanup.push(() => destination.close());
      const hub = await startResearchHub(binary!, destination.daemon.paseoHome, destination.workspace.id);
      cleanup.push(() => hub.close());
      expect(source.daemon.serverId).not.toBe(destination.daemon.serverId);
      expect(source.workspace.id).not.toBe(destination.workspace.id);

      const cli = (home: string, args: string[], input?: string) => JSON.parse(execFileSync(binary!,
        ["--home", home, "--json", ...args], { input, encoding: "utf8", timeout: 20_000, stdio: ["pipe", "pipe", "pipe"] }));
      const { invitation } = cli(destination.daemon.paseoHome, ["host", "invite", "--interact"]);
      const paired = cli(source.daemon.paseoHome, ["host", "pair", "--name", destinationLabel], invitation);
      expect(paired).toMatchObject({ id: destination.daemon.serverId, scope: "interact", device_id: expect.any(String) });
      const registration = (await source.client.listHosts()).hosts.find(item => item.serverId === destination.daemon.serverId);
      if (!registration) throw new Error("Missing paired registration");
      await source.client.updateHost(registration.registrationId, { label: destinationLabel });
      const grant = await destination.client.createCollaborationInvite(destination.workspace.id, "editor");
      const { membership } = await destination.client.acceptCollaborationInvite({
        invitation: grant.invitation, subjectId: paired.device_id, subjectKind: "device",
      });
      expect(membership).toMatchObject({ workspaceId: destination.workspace.id, subjectId: paired.device_id, role: "editor" });

      const destinationContext = await browser.newContext({ viewport: { width, height: 920 } });
      cleanup.push(() => destinationContext.close());
      const ownerPage = await destinationContext.newPage();
      async function openOwner(owner: Page, host: typeof source, agentTitle: string) {
        owner.setDefaultTimeout(20_000);
        const agent = await host.client.createAgent({ provider: "mock", cwd: host.repo.path,
          workspaceId: host.workspace.id, title: agentTitle });
        await owner.setViewportSize({ width, height: 920 });
        await owner.routeWebSocket(/:(6767)\b/, socket => socket.close());
        await owner.addInitScript(record => {
          localStorage.setItem("@pilsner:e2e", "1");
          localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
          localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
        }, host.record);
        await owner.goto(new URL(buildAgentRoute(host.workspace.id, agent.id, host.daemon.serverId), baseURL!).toString());
      }

      const git = (...args: string[]) => execFileSync("git", args, { cwd: destination.repo.path, encoding: "utf8" }).trim();
      const baselineCommit = git("rev-parse", "HEAD");
      const inputPath = join(destination.repo.path, "README.md");
      const baselineSize = (await readFile(inputPath)).byteLength;
      await writeFile(inputPath, "A different README on the current branch.\n");
      git("commit", "-am", "Advance the fixture branch after pinning its baseline");
      expect(git("rev-parse", "HEAD")).not.toBe(baselineCommit);

      await openOwner(ownerPage, destination, "Destination workspace");
      const ownerButton = (name: string) => ownerPage.getByRole("button", { name, exact: true });
      await openExperiments(ownerPage);
      await ownerPage.getByRole("textbox", { name: "Experiment title", exact: true }).fill(title);
      await ownerPage.getByRole("textbox", { name: "Baseline (HEAD or full commit)", exact: true }).fill(baselineCommit);
      await ownerButton("Create experiment").click();
      await ownerButton("Schedule experiment").click();
      await ownerButton("Hourly").click();
      await ownerPage.getByLabel("Experiment run limit", { exact: true }).fill("1");
      await ownerButton("Create experiment schedule").click();
      await expect(ownerPage.getByText("Experiment schedule created. Manage it in Schedules.")).toBeVisible();
      const [schedule] = (await destination.client.scheduleList()).schedules;
      const [experiment] = (await destination.client.listExperiments(destination.workspace.id)).experiments;
      expect(experiment).toMatchObject({ baselineCommit, allowedCommands: ["pilsner:source-bytes"],
        evaluator: { command: "pilsner:source-bytes", metricName: "bytes" } });
      expect(schedule).toMatchObject({ maxRuns: 1, target: { type: "experiment", experimentId: experiment.id,
        workspaceId: destination.workspace.id, targetHostId: destination.daemon.serverId } });
      let destinationClient = destination.client;
      let sourceClient = source.client;
      const logs = async () => (await destinationClient.scheduleLogs({ id: schedule.id })).runs;
      const ledger = () => destinationClient.inspectExperiment(experiment.id);
      const expectNoExecution = async () => {
        expect(await logs()).toEqual([]);
        expect(await ledger()).toMatchObject({ runs: [], attempts: [] });
      };

      await ownerButton("Close experiments").click();
      await ownerPage.goto(new URL(buildSchedulesRoute(), baseURL!).toString());
      await ownerPage.getByTestId("schedule-row-" + schedule.id).click();
      await ownerButton("Refresh Hub status").click();
      const readTarget = await captureCopy(ownerPage);
      await ownerButton("Copy Hub target").click();
      await expect.poll(readTarget).toMatch(/^pilsner-research-v1:/);
      await ownerButton("Review enable pickup").click();
      const pairedTransfers = ownerPage.getByRole("checkbox", { name: "Allow paired Hub transfers", exact: true });
      await expect(pairedTransfers).not.toBeChecked();
      await ownerButton("Enable Hub pickup").click();
      await expect(ownerPage.getByText("Pickup enabled", { exact: true })).toBeVisible();

      const consolePage = await destinationContext.newPage();
      consolePage.setDefaultTimeout(20_000);
      await hub.open(consolePage);
      const hubButton = (name: string) => consolePage.getByRole("button", { name, exact: true });
      await consolePage.getByText("New Research trigger", { exact: true }).click();
      await consolePage.getByLabel("Saved Hub target").fill(readTarget());
      await hubButton("Fill target fields").click();
      await consolePage.getByLabel("Research trigger slug").fill("measure");
      await hubButton("Review Research trigger").click();
      await expect(consolePage.locator("#experiment-trigger-facts")).toContainText(experiment.id);
      await hubButton("Publish Research trigger").click();
      await expect(consolePage.getByText("Research trigger published as revision 1.", { exact: true })).toBeVisible();
      await consolePage.getByLabel("Existing triggers").selectOption("measure");
      const readTransfer = await captureCopy(consolePage);
      await hubButton("Review Swarm transfer").click();
      await expect(consolePage.locator("#research-run-scope")).toContainText(schedule.id);
      await hubButton("Create Swarm transfer").click();
      await hubButton("Copy Swarm transfer").click();
      const prefix = "pilsner-swarm-research-v1:";
      await expect.poll(readTransfer).toMatch(/^pilsner-swarm-research-v1:/);
      const transfer = readTransfer();
      const { hostId, experimentId, ...pin } = JSON.parse(transfer.slice(prefix.length));
      expect({ hostId, experimentId, ...pin }).toEqual({ hostId: destination.daemon.serverId, experimentId: experiment.id,
        workspaceId: destination.workspace.id, hubOrigin: hub.origin, workerId: hub.worker, scheduleId: schedule.id,
        trigger: "measure", revision: 1, runId: expect.stringMatching(/^[a-f0-9-]{36}$/), expiresMs: expect.any(Number) });
      await consolePage.close();

      await openOwner(page, source, "Source workspace");
      await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await page.getByTestId("workspace-header-swarms").click();
      const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const button = (name: string) => panel.getByRole("button", { name, exact: true });
      const field = (name: string) => panel.getByRole("textbox", { name, exact: true });
      await field("Hub Research transfer").fill(transfer);
      await button("Review transfer").click();
      await expect(panel.getByRole("alert").filter({ hasText: "Could not verify the paired destination." })).toBeVisible();
      await expect(button("Add reviewed measurement")).toHaveCount(0);
      expect((await source.client.listSwarms(source.workspace.id)).swarms).toEqual([]);
      await expectNoExecution();

      // A pickup mutation consumes its review on this connection.
      await ownerButton("Refresh Hub status").click();
      await ownerButton("Review disable pickup").click();
      await ownerButton("Disable Hub pickup").click();
      await expect(ownerPage.getByText("Pickup disabled", { exact: true })).toBeVisible();
      await ownerButton("Refresh Hub status").click();
      await ownerButton("Review enable pickup").click();
      await pairedTransfers.click();
      await expect(pairedTransfers).toBeChecked();
      await ownerButton("Enable Hub pickup").click();
      await expect(ownerPage.getByText("Paired Hub transfers allowed for this one-use schedule. Restart clears this choice.", { exact: true })).toBeVisible();
      await expectNoExecution();

      await field("Swarm name").fill("Review paired Hub evidence");
      await field("Provider budget").fill("0");
      await button("Remove 1. Analyze task").click();
      await button("Remove 1. Implement changes").click();
      await field("Node 1 name").fill("Local join");
      await button("Review transfer").click();
      await expect(panel.getByText("Frozen baseline: " + baselineCommit, { exact: true })).toBeVisible();
      await expect(panel.getByText(destinationLabel + " (" + destination.daemon.serverId + ")", { exact: true })).toBeVisible();
      await expect(panel.getByText(pin.runId, { exact: true })).toBeVisible();
      await button("Add reviewed measurement").click();
      await button("Choose prerequisites for 1. Local join").click();
      await panel.getByRole("checkbox", { name: "2. " + nodeTitle + " prerequisite for 1. Local join", exact: true }).click();
      await button("Create visual DAG").click();
      await expect(panel.getByRole("heading", { name: "Hosts for Hub Research", exact: true })).toBeVisible();
      const [swarm] = (await source.client.listSwarms(source.workspace.id)).swarms;
      const [followUp, measurement] = swarm.nodes;
      expect(measurement).toMatchObject({ topology: "hub", hostId, experimentId, hubMeasurement: pin,
        pairedMeasurement: { workspaceId: destination.workspace.id, registrationId: registration.registrationId,
          binding: expect.stringMatching(/^[a-f0-9]{64}$/) } });
      expect(followUp.dependsOn).toEqual([measurement.id]);
      const inspect = () => sourceClient.inspectSwarm(swarm.id);
      const attempt = async (id: string) => (await inspect()).attempts.find(item => item.nodeId === id);
      await expect(button("Run")).toBeDisabled();
      await button("Allow Hub measurement hosts").click();
      await expect(button("Run")).toBeDisabled();
      await button("Save policy").click();
      await expect.poll(async () => (await inspect()).policy.hostAllowlist).toEqual([source.daemon.serverId, destination.daemon.serverId]);
      await button("Run").click();
      await expect.poll(async () => (await attempt(measurement.id))?.status).toBe("queued");
      expect(await attempt(followUp.id)).toBeUndefined();
      await expect(button("Review Hub dispatch for " + nodeTitle)).toHaveCount(0);
      await button("Run paired measurement " + nodeTitle).click();
      const confirm = button("Confirm measurement on selected host");
      await confirm.scrollIntoViewIfNeeded();
      await expectNoExecution();
      await page.screenshot({ path: info.outputPath("paired-dispatch.png") });
      await confirm.click();
      await expect.poll(async () => (await ledger()).runs[0]?.status, { timeout: 25_000 }).toBe("paused");
      await expect(panel.getByText(/Ready for review\. Open Research on Research owner/)).toBeVisible();
      await expect(page.getByRole("button", { name: "Keep result", exact: true })).toHaveCount(0);
      expect(await attempt(followUp.id)).toBeUndefined();

      const [pending] = (await ledger()).runs;
      expect(pending.id).toMatch(/^exprun_schedule_[0-9a-f]{64}$/);
      if (outcome === "cancel" || outcome === "revoke") {
        if (outcome === "cancel") {
          await button("Cancel run").click();
          await button("Confirm cancellation").click();
          await expect.poll(async () => (await inspect()).runs[0]?.status).toBe("canceled");
          await expect.poll(async () => (await ledger()).runs[0]?.status).toBe("canceled");
          await expect.poll(async () => (await inspect()).pairedMeasurementStates?.[0]?.stage).toBe("canceled");
        } else {
          await destinationClient.revokeCollaborationMembership({
            workspaceId: destination.workspace.id, subjectId: paired.device_id, expectedRevision: membership.revision,
          });
          await expect.poll(async () => (await attempt(measurement.id))?.status, { timeout: 15_000 }).toBe("failed");
          expect((await ledger()).runs[0]?.status).toBe("paused");
        }
        await expect(destinationClient.decideExperiment({
          runId: pending.id, decision: "keep", idempotencyKey: randomUUID(), reason: "No longer authorized",
        })).rejects.toThrow(outcome === "cancel" ? "experiment has no result to review" : "experiment control requires editor role");
        expect(await attempt(followUp.id)).toBeUndefined();
        expect((await ledger()).runs.map(run => run.id)).toEqual([pending.id]);
        expect(await logs()).toHaveLength(1);
        return;
      }
      if (outcome === "restart") {
        const [started] = (await inspect()).runs;
        await source.daemon.stop();
        await destination.daemon.restart();
        destinationClient = await destination.connect();
        cleanup.push(() => destinationClient.close());
        await source.daemon.restart();
        sourceClient = await source.connect();
        cleanup.push(() => sourceClient.close());
        expect((await ledger()).runs.map(run => run.id)).toEqual([pending.id]);
        expect((await inspect()).runs.map(run => run.id)).toEqual([started.id]);
        await page.reload();
        await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
        await page.getByTestId("workspace-header-swarms").click();
        await expect(panel.getByText(/Ready for review\. Open Research on Research owner/)).toBeVisible();
        expect(await logs()).toHaveLength(1);
      }
      await ownerPage.goto(new URL("/needs-you", baseURL!).toString());
      const inbox = ownerPage.getByTestId("needs-you-group-" + destination.daemon.serverId);
      await inbox.getByRole("button", { name: /Review experiment, Paired Hub baseline/ }).click();
      await expect(ownerButton("Launch")).toHaveCount(0);
      await expect(ownerPage.getByText(`bytes: ${baselineSize} (v1)`, { exact: true })).toBeVisible();
      await ownerPage.getByRole("textbox", { name: "Review reason" }).fill("Verified the frozen README byte count");
      await ownerButton("Keep result").click();
      await expect(ownerPage.getByText("Measurement kept", { exact: true })).toBeVisible();

      await expect.poll(async () => (await attempt(measurement.id))?.status, { timeout: 25_000 }).toBe("waiting_evidence");
      expect(await attempt(followUp.id)).toBeUndefined();
      await button("Review evidence for " + nodeTitle).click();
      await button("Record evaluation for " + nodeTitle).click();
      await field("Evaluation rubric").fill("Compare the result to the frozen destination input");
      await field("Evaluation reason").fill("The destination owner kept the expected byte count");
      await button("Pass evaluation").click();
      await expect.poll(async () => (await attempt(measurement.id))?.status).toBe("completed");
      await expect.poll(async () => (await attempt(followUp.id))?.status).toBe("queued");

      const kept = await ledger();
      expect(kept.runs).toMatchObject([{ status: "kept", attemptCount: 1 }]);
      expect(kept.attempts).toHaveLength(1);
      expect(kept.metrics).toMatchObject([{ name: "bytes", value: String(baselineSize) }]);
      expect(await logs()).toMatchObject([{ experimentRunId: kept.runs[0].id, agentId: null }]);
      const result = await inspect();
      expect(result.attempts.filter(item => item.nodeId === measurement.id)).toHaveLength(1);
      expect(result.evaluations).toHaveLength(1);
      expect((await sourceClient.listExperiments(source.workspace.id)).experiments).toEqual([]);
      expect((await sourceClient.scheduleList()).schedules).toEqual([]);
    } finally {
      const errors: unknown[] = [];
      for (const close of cleanup.reverse()) {
        try { await close(); } catch (error) { errors.push(error); }
      }
      if (errors.length) throw new AggregateError(errors, "Could not clean up paired Hub fixtures");
    }
  });
}

for (const width of [1440, 390]) for (const delivery of ["pickup", "Swarm transfer"] as const) {
  metroTest(`accepts one Hub measurement after owner review via ${delivery} at ${width}px`, async ({ page }, info) => {
    const binary = process.env.PILSNER_E2E_BINARY;
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires a disposable Rust host and Hub");
    metroTest.setTimeout(120_000);
    await page.setViewportSize({ width, height: 920 });
    const host = await startExperimentHost("Research worker");
    let hub: Awaited<ReturnType<typeof startResearchHub>> | undefined;
    try {
      const { client, workspace, daemon, repo } = host;
      hub = await startResearchHub(binary!, daemon.paseoHome, workspace.id);
      const agent = await client.createAgent({ provider: "mock", cwd: repo.path,
        workspaceId: workspace.id, title: "Schedule observer" });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(record => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, host.record);
      await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
      const button = (name: string) => page.getByRole("button", { name, exact: true });
      await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await page.getByTestId("workspace-header-experiments").click();
      await page.getByRole("textbox", { name: "Experiment title" }).fill("Hub baseline");
      await button("Create experiment").click();
      await button("Schedule experiment").click();
      await button("Hourly").click();
      await page.getByLabel("Experiment run limit", { exact: true }).fill(delivery === "pickup" ? "2" : "1");
      await button("Create experiment schedule").click();
      await expect(page.getByText("Experiment schedule created. Manage it in Schedules.")).toBeVisible();
      const [schedule] = (await client.scheduleList()).schedules;
      const [experiment] = (await client.listExperiments(workspace.id)).experiments;
      const id = schedule.id;
      await button("Close experiments").click();
      await page.goto(buildSchedulesRoute());
      await page.getByTestId("schedule-row-" + id).click();
      await button("Refresh Hub status").click();
      const readTarget = await captureCopy(page);
      await button("Copy Hub target").click();
      await expect.poll(readTarget).toMatch(/^pilsner-research-v1:/);
      const clipboard = readTarget();
      const details = JSON.parse(clipboard.slice("pilsner-research-v1:".length));
      expect(details).toEqual({ hubOrigin: hub.origin, workerId: hub.worker, scheduleId: id,
        workspaceId: workspace.id, experimentId: experiment.id, targetHostId: daemon.serverId });
      const consolePage = await page.context().newPage();
      await consolePage.setViewportSize({ width, height: 920 });
      await hub.open(consolePage);
      const hubButton = (name: string) => consolePage.getByRole("button", { name, exact: true });
      await consolePage.getByText("New Research trigger", { exact: true }).click();
      const paste = consolePage.getByLabel("Saved Hub target");
      await paste.fill(clipboard.replace(hub.origin, "https://unrelated.example"));
      await hubButton("Fill target fields").click();
      await expect(consolePage.getByText("That schedule belongs to another Hub.")).toBeVisible();
      await expect(consolePage.getByLabel("Research workspace ID")).toHaveValue("");
      await paste.fill(clipboard);
      await hubButton("Fill target fields").click();
      await consolePage.getByLabel("Research trigger slug").fill("measure");
      await hubButton("Review Research trigger").click();
      await expect(consolePage.locator("#experiment-trigger-facts")).toContainText(experiment.id);
      await hubButton("Publish Research trigger").click();
      await consolePage.getByText("Research trigger published as revision 1.", { exact: true }).waitFor();
      await consolePage.getByLabel("Existing triggers").selectOption("measure");
      if (delivery === "Swarm transfer") {
        const readTransfer = await captureCopy(consolePage);
        await hubButton("Review Swarm transfer").click();
        await expect(consolePage.locator("#research-run-scope")).toContainText(id);
        await hubButton("Create Swarm transfer").click();
        await hubButton("Copy Swarm transfer").click();
        await expect.poll(readTransfer).toMatch(/^pilsner-swarm-research-v1:/);
        await consolePage.close();
        await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
        await reviewSwarmTransfer(page, host, readTransfer(), experiment.id, id, info.outputPath("dispatch.png"));
        return;
      }
      await hubButton("Review measurement request").click();
      await expect(consolePage.locator("#research-run-scope")).toContainText(id);
      await hubButton("Cancel request").click();
      await hubButton("Review measurement request").click();
      await hubButton("Queue measurement").click();
      const status = consolePage.locator("#research-run-status");
      await expect(status).toHaveText(/^Measurement queued\. Hub run: /);
      const runId = (await status.innerText()).match(/Hub run: ([a-f0-9-]+)/)?.[1];
      expect(runId).toBeTruthy();
      await consolePage.close();
      await button("Review enable pickup").click();
      await expect(page.getByText("Worker: " + hub.worker, { exact: true })).toBeVisible();
      await button("Show target IDs").click();
      await expect(page.getByText("Schedule: " + id, { exact: true })).toBeVisible();
      await button("Cancel change").click();
      expect((await client.scheduleLogs({ id })).runs).toHaveLength(0);
      await button("Review enable pickup").click();
      await button("Enable Hub pickup").scrollIntoViewIfNeeded();
      await page.screenshot({ path: info.outputPath(`review-${width}.png`) });
      await button("Enable Hub pickup").click();
      await expect(page.getByText("Pickup enabled", { exact: true })).toBeVisible();
      await expect.poll(async () => (await client.getHubExperimentSchedule(id)).lastRunId,
        { timeout: 25_000 }).toBe(runId);
      await button("Refresh Hub status").click();
      await expect(page.getByText("Last Hub run: " + runId, { exact: true })).toBeVisible();
      await button("Review disable pickup").click();
      await button("Disable Hub pickup").click();
      await expect(page.getByText("Pickup disabled", { exact: true })).toBeVisible();
      expect((await client.getHubExperimentSchedule(id)).enabled).toBe(false);
      const logs = (await client.scheduleLogs({ id })).runs;
      expect(logs).toHaveLength(1);
      expect(logs[0].agentId).toBeNull();
      await expect.poll(async () => (await client.inspectExperiment(experiment.id)).runs).toMatchObject([
        { id: logs[0].experimentRunId, status: "paused", attemptCount: 1 },
      ]);
      await page.screenshot({ path: info.outputPath(`disabled-${width}.png`) });
    } finally {
      try { await hub?.close(); } finally { await host.close(); }
    }
  });
}

for (const width of [1440, 390]) {
  metroTest(`reviews a unique sweep winner and refuses a tie at ${width}px`, async ({ page }) => {
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
      "Requires a disposable authenticated Rust host");
    metroTest.setTimeout(90_000);
    await page.setViewportSize({ width, height: 920 });
    const host = await startExperimentHost("Sweep lab");
    try {
      const { client, workspace, daemon, repo } = host;
      const agent = await client.createAgent({ provider: "mock", cwd: repo.path,
        workspaceId: workspace.id, title: "Research observer" });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(record => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, host.record);
      await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
      await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await page.getByTestId("workspace-header-experiments").click();
      const button = (name: string) => page.getByRole("button", { name, exact: true });
      const field = (name: string) => page.getByRole("textbox", { name, exact: true });
      const label = (value: string) => page.getByText(value, { exact: true });
      const file = join(repo.path, "README.md");
      const original = await readFile(file, "utf8");
      expect(original).toBe("# Temp Repo\n");
      await field("Experiment title").fill("Find shortest label");
      await button("Parameter sweep").click();
      await expect(field("File to vary")).toHaveValue("README.md");
      await field("Exact text to replace").fill("Temp Repo");
      await field("Alternatives (one per line)").fill("Demo\nA");
      await button("Create experiment").click();
      await button("Launch").click();
      await expect(label("Best alternative: 2")).toBeVisible({ timeout: 20_000 });
      for (const value of ["12 bytes", "7 bytes", "4 bytes", "- Temp Repo", "+ A"]) {
        await expect(label(value)).toBeVisible();
      }
      const [experiment] = (await client.listExperiments(workspace.id)).experiments;
      const initial = await client.inspectExperiment(experiment.id);
      const result = initial.attempts[0].sweepResult!;
      expect(result.trials.map(item => item.value)).toEqual(["12", "7", "4"]);
      expect(result.trials[2].digest).toBe(initial.artifacts[0].digest);
      await expect(label("Candidate digest: " + result.trials[2].digest)).toBeVisible();
      await expect(button("Keep result")).toBeDisabled();
      await field("Review reason").fill("Reviewed the winning change");
      await button("Keep result").click();
      await expect(label("KEPT")).toBeVisible();
      expect(await readFile(file, "utf8")).toBe(original);
      await button("Launch").click();
      await expect(label("Review measurement")).toBeVisible({ timeout: 20_000 });
      await button("Compare run 1").click();
      await expect(label("Review: Reviewed the winning change")).toBeVisible();
      await expect(label("Candidate digest: " + result.trials[2].digest)).toHaveCount(2);
      const historical = await client.inspectExperimentRun(experiment.id, initial.runs[0].id);
      expect(historical.attempts[0].sweepResult).toEqual(result);
      await field("Review reason").fill("Duplicate measurement");
      await button("Discard result").click();
      await expect(label("DISCARDED")).toBeVisible();
      await field("Experiment title").fill("Tie");
      await field("Alternatives (one per line)").fill("X\nY");
      await button("Create experiment").click();
      await expect(button("Tie")).toBeVisible();
      await button("Launch").click();
      await expect(page.getByText("No single alternative beat the original.", { exact: false })).toBeVisible({ timeout: 20_000 });
      await field("Review reason").fill("No unique winner");
      await expect(button("Keep result")).toBeDisabled();
      await button("Discard result").click();
      await expect(label("DISCARDED")).toBeVisible();
      expect(await readFile(file, "utf8")).toBe(original);
    } finally { await host.close(); }
  });

  metroTest(`schedules a pinned experiment and opens its invocation log at ${width}px`, async ({ page }) => {
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
      "Requires a disposable authenticated Rust host");
    metroTest.setTimeout(90_000);
    await page.setViewportSize({ width, height: 920 });
    const host = await startExperimentHost("Lab host");
    try {
      const { client, workspace, daemon, repo } = host;
      const agent = await client.createAgent({
        provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Lab observer",
      });
      await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
      await page.addInitScript(record => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, host.record);
      await page.goto(buildAgentRoute(workspace.id, agent.id, daemon.serverId));
      await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await page.getByTestId("workspace-header-experiments").click();
      const button = (name: string) => page.getByRole("button", { name, exact: true });
      await page.getByRole("textbox", { name: "Experiment title" }).fill("Measure bundle size");
      await button("Create experiment").click();
      await button("Schedule experiment").click();
      await button("Hourly").click();
      const field = page.getByLabel("Experiment run limit", { exact: true });
      await field.fill("33");
      await button("Create experiment schedule").click();
      await expect(page.getByText("Run limit must be a whole number from 1 to 32.")).toBeVisible();
      expect((await client.scheduleList()).schedules).toEqual([]);
      await field.fill("3");
      await button("Create experiment schedule").click();
      await expect(page.getByText("Experiment schedule created. Manage it in Schedules.")).toBeVisible();
      const { experiments } = await client.listExperiments(workspace.id);
      const { schedules } = await client.scheduleList();
      expect(schedules).toMatchObject([{
        prompt: "", maxRuns: 3, target: { type: "experiment", experimentId: experiments[0].id,
          workspaceId: workspace.id, targetHostId: daemon.serverId },
      }]);
      const id = schedules[0].id;
      await button("Close experiments").click();
      await page.goto(buildSchedulesRoute());
      const row = page.getByTestId("schedule-row-" + id);
      await expect(row).toContainText("Measure bundle size");
      const menu = async (action: string) => {
        await row.hover();
        await page.getByTestId("schedule-kebab-" + id).click();
        await page.getByTestId("schedule-menu-" + action + "-" + id).click();
      };
      for (const [action, status] of [["pause", "paused"], ["resume", "active"]]) {
        await menu(action);
        await expect.poll(async () => (await client.scheduleList()).schedules[0]?.status).toBe(status);
      }
      await menu("run");
      await expect.poll(async () => (await client.scheduleLogs({ id })).runs[0]?.status).toBe("succeeded");
      const run = (await client.scheduleLogs({ id })).runs[0];
      expect(run.agentId).toBeNull();
      expect(run.experimentRunId).toMatch(/^exprun_schedule_/);
      await row.click();
      await expect(page.getByText("Experiment run: " + run.experimentRunId, { exact: true })).toBeVisible();
      await expect.poll(async () => (await client.inspectExperiment(experiments[0].id)).runs).toMatchObject([
        { id: run.experimentRunId, status: "paused", attemptCount: 1 },
      ]);
    } finally { await host.close(); }
  });
}

metroTest("launches on a selected connected host and recovers a lost receipt", async ({ page }) => {
  metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
    "Requires two isolated Rust daemons in the loopback launcher");
  metroTest.setTimeout(90_000);
  const source = await startExperimentHost("Source host");
  try {
    const target = await startExperimentHost("Destination host");
    try {
      const agent = await source.client.createAgent({
        provider: "mock", cwd: source.repo.path, workspaceId: source.workspace.id, title: "Source workspace",
      });
      await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
      await page.addInitScript((hosts) => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify(hosts));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, [source.record, target.record]);

      let blockedReceipt = false;
      let dropReceipt = true;
      await page.routeWebSocket("ws://" + target.endpoint + "/ws", (socket) => {
        const upstream = socket.connectToServer();
        upstream.onMessage((message) => {
          if (dropReceipt && typeof message === "string" &&
              message.includes('"workspace.experiment.control.response"')) {
            blockedReceipt = true;
            return;
          }
          socket.send(message);
        });
      });
      await page.goto(buildAgentRoute(source.workspace.id, agent.id, source.daemon.serverId));
      await openDestination(page, "Destination host", target.workspace.name);
      await page.getByRole("textbox", { name: "Experiment title" }).fill("Remote fixture experiment");
      await page.getByRole("button", { name: "Create experiment" }).click();
      const launch = page.getByRole("button", { name: "Launch", exact: true });
      await expect(launch).toBeEnabled();
      await launch.click();
      await expect.poll(() => blockedReceipt).toBe(true);

      const { experiments: stored } = await target.client.listExperiments(target.workspace.id);
      expect(stored).toHaveLength(1);
      expect(stored[0]).toMatchObject({
        title: "Remote fixture experiment", targetHostId: target.daemon.serverId,
        ownerId: "local-owner", workspaceId: target.workspace.id,
      });
      expect((await source.client.listExperiments(source.workspace.id)).experiments).toEqual([]);

      const { runs } = await target.client.inspectExperiment(stored[0].id);
      expect(runs).toHaveLength(1);
      expect(runs[0].attemptCount).toBe(1);
      expect(runs[0].id).toMatch(/^exprun_/);
      const requestId = runs[0].id.slice("exprun_".length);
      await target.client.createExperiment({ ...stored[0], id: "exp_" + randomUUID(), title: "Another experiment on that host" });
      await target.daemon.restart();
      dropReceipt = false;
      await page.reload();
      await openExperiments(page);
      await expect(page.getByText("Run receipt: " + runs[0].id)).toBeVisible();
      await expect(page.getByText("Host: Destination host", { exact: true })).toBeVisible();
      await expect(page.getByRole("button", { name: "Retry launch receipt" })).toHaveCount(0);
      await expect(page.getByText("bytes: 12 (v1)", { exact: true })).toBeVisible();
      await page.getByRole("textbox", { name: "Review reason" }).fill("Verified the recovered measurement");
      await page.getByRole("button", { name: "Keep result", exact: true }).click();
      await expect(page.getByText("KEPT", { exact: true })).toBeVisible();

      // Replay the same receipt after the restart using a fresh authenticated socket.
      const fresh = await target.connect();
      try {
        const replay = await fresh.controlExperiment({
          experimentId: stored[0].id, action: "launch", targetHostId: target.daemon.serverId, requestId,
        });
        expect(replay.run.id).toBe(runs[0].id);
        const recovered = await fresh.inspectExperiment(stored[0].id);
        expect(recovered.runs).toHaveLength(1);
        expect(recovered.attempts).toHaveLength(1);
        expect(recovered.runs[0].status).toBe("kept");

        const Client = await loadDaemonClientConstructor<DaemonClientConfig, DaemonClient>();
        const reader = new Client({
          url: "ws://127.0.0.1:" + target.daemon.port + "/ws",
          clientId: "experiment-unprivileged-" + randomUUID(),
          clientType: "cli", password: fixturePassword,
          webSocketFactory: createNodeWebSocketFactory(),
        });
        try {
          await reader.connect();
          await expect(reader.controlExperiment({
            experimentId: stored[0].id, action: "launch", targetHostId: target.daemon.serverId, requestId,
          })).rejects.toThrow(/authenticated subject|membership/);
        } finally { await reader.close(); }

        await expect(fresh.controlExperiment({
          experimentId: stored[0].id, action: "launch", targetHostId: source.daemon.serverId, requestId: randomUUID(),
        })).rejects.toThrow("destination host");
        await expect(fresh.controlExperiment({
          experimentId: stored[0].id, action: "launch", requestId,
        })).rejects.toThrow("recorded destination");
        await expect(source.client.createExperiment({
          ...stored[0], id: "exp_" + randomUUID(), workspaceId: source.workspace.id,
        })).rejects.toThrow("destination host");
        expect((await source.client.listExperiments(source.workspace.id)).experiments).toEqual([]);
      } finally {
        await fresh.close();
      }
    } finally { await target.close(); }
  } finally { await source.close(); }
});

metroTest("a paired Interact device needs editor access on the destination workspace", async ({ page }) => {
  const binary = process.env.PILSNER_E2E_BINARY;
  metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary,
    "Requires isolated Rust daemons and relay in the loopback launcher");
  metroTest.setTimeout(90_000);
  const relay = await startSetupRelay(binary!);
  try {
    const source = await startExperimentHost("Experiment manager");
    try {
      const target = await startExperimentHost("Paired experiment device", relay.endpoint);
      try {
        const { invitation } = JSON.parse(execFileSync(binary!, [
          "--home", target.daemon.paseoHome, "--json", "host", "invite", "--interact",
        ], { encoding: "utf8" }));
        const paired = JSON.parse(execFileSync(binary!, [
          "--home", source.daemon.paseoHome, "--json", "host", "pair", "--name", "Paired experiment device",
        ], { input: invitation, encoding: "utf8" }));
        expect(paired).toMatchObject({ id: target.daemon.serverId, scope: "interact" });
        const agent = await source.client.createAgent({
          provider: "mock", cwd: source.repo.path, workspaceId: source.workspace.id, title: "Manager workspace",
        });
        const connection = { id: `via:${source.daemon.serverId}`, type: "routed", originServerId: source.daemon.serverId };
        const host = { ...target.record, connections: [connection], preferredConnectionId: connection.id };
        await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
        await page.routeWebSocket("ws://" + target.endpoint + "/ws", () => {
          throw new Error("Paired device was contacted through a direct browser route");
        });
        await page.addInitScript((records) => {
          localStorage.setItem("@pilsner:e2e", "1");
          localStorage.setItem("@pilsner:daemon-registry", JSON.stringify(records));
          localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
        }, [source.record, host]);
        await page.goto(buildAgentRoute(source.workspace.id, agent.id, source.daemon.serverId));
        await openExperiments(page);
        await page.getByRole("button", { name: "Paired experiment device", exact: true }).click();
        await expect(page.getByText("This host does not support verified experiment launches.")).toBeVisible({ timeout: 20_000 });
        await expect(page.getByRole("button", { name: "Create experiment" })).toHaveCount(0);
        expect((await source.client.listExperiments(source.workspace.id)).experiments).toEqual([]);
        expect((await target.client.listExperiments(target.workspace.id)).experiments).toEqual([]);

        // A destination owner grants the authenticated device a separate Roam editor membership.
        const invite = await target.client.createCollaborationInvite(target.workspace.id, "editor");
        const { membership } = await target.client.acceptCollaborationInvite({
          invitation: invite.invitation, subjectId: paired.device_id, subjectKind: "device",
        });
        await page.reload();
        await openExperiments(page);
        const selectedWorkspace = page.getByRole("dialog").getByRole("button", { name: target.workspace.name, exact: true });
        await expect(selectedWorkspace).toBeVisible();
        await selectedWorkspace.click();
        await page.getByRole("textbox", { name: "Experiment title" }).fill("Paired measurement");
        await page.getByRole("button", { name: "Create experiment" }).click();
        await page.getByRole("button", { name: "Launch", exact: true }).click();
        await expect(page.getByText("bytes: 12 (v1)", { exact: true })).toBeVisible({ timeout: 20_000 });
        await page.getByRole("textbox", { name: "Review reason" }).fill("Verified over the paired relay");
        await page.getByRole("button", { name: "Keep result", exact: true }).click();
        await expect(page.getByText("KEPT", { exact: true })).toBeVisible();
        const { experiments } = await target.client.listExperiments(target.workspace.id);
        expect(experiments).toHaveLength(1);
        expect(experiments[0].ownerId).toBe(paired.device_id);
        expect((await source.client.listExperiments(source.workspace.id)).experiments).toEqual([]);

        const subject = { workspaceId: target.workspace.id, subjectId: paired.device_id };
        const changed = await target.client.updateCollaborationMembership({
          ...subject, role: "viewer", expectedRevision: membership.revision,
        });
        expect(changed.membership).toMatchObject({ ...subject, role: "viewer", revoked: false });
        expect(changed.membership.revision).toBeGreaterThan(membership.revision);
        const removed = await target.client.revokeCollaborationMembership({
          ...subject, expectedRevision: changed.membership.revision,
        });
        expect(removed.membership).toMatchObject({ ...subject, revoked: true });
        expect(removed.membership.revision).toBeGreaterThan(changed.membership.revision);
        const revoked = JSON.parse(execFileSync(binary!, [
          "--home", target.daemon.paseoHome, "--json", "host", "revoke", paired.device_id,
        ], { encoding: "utf8" }));
        expect(revoked.revoked).toBe(true);
        await expect(page.getByRole("button", { name: "Launch", exact: true })).toHaveCount(0);
      } finally { await target.close(); }
    } finally { await source.close(); }
  } finally { await relay.stop(); }
});

metroTest("authors and reviews a measured experiment without reopening the ledger", async ({ page }) => {
  metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY,
    "Requires an isolated Rust daemon in the loopback launcher");
  metroTest.setTimeout(90_000);
  const source = await startExperimentHost("Experiment host");
  try {
    const agent = await source.client.createAgent({
      provider: "mock", cwd: source.repo.path, workspaceId: source.workspace.id, title: "Experiment workspace",
    });
    await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
    await page.addInitScript((record) => {
      localStorage.setItem("@pilsner:e2e", "1");
      localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
      localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
    }, source.record);
    await page.goto(buildAgentRoute(source.workspace.id, agent.id, source.daemon.serverId));
    await page.getByTestId("workspace-header-menu-trigger").click();
    await page.getByTestId("workspace-header-experiments").click();

    await page.getByRole("textbox", { name: "Experiment title" }).fill("Count committed bytes");
    await page.getByRole("textbox", { name: "Hypothesis (optional)" }).fill("The committed README is measurable");
    await expect(page.getByRole("textbox", { name: "Committed input paths (one per line)" })).toHaveValue("README.md");
    await page.getByRole("button", { name: "Create experiment" }).click();
    const launch = page.getByRole("button", { name: "Launch", exact: true });
    await expect(launch).toBeEnabled();
    await launch.click();

    await expect(page.getByText("Review measurement", { exact: true })).toBeVisible({ timeout: 20000 });
    await expect(page.getByText("bytes: 12 (v1)", { exact: true })).toBeVisible();
    await expect(page.getByText(/Provider cost: \$0\.00$/)).toBeVisible();
    await expect(page.getByText(/^Provenance: /)).toBeVisible();
    await expect(page.getByRole("button", { name: "Resume", exact: true })).toHaveCount(0);
    const keep = page.getByRole("button", { name: "Keep result", exact: true });
    await expect(keep).toBeDisabled();
    await page.getByRole("textbox", { name: "Review reason" }).fill("Validated the committed README measurement");
    await keep.click();
    await expect(page.getByText("KEPT", { exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);

    const { experiments } = await source.client.listExperiments(source.workspace.id);
    expect(experiments[0]).toMatchObject({
      title: "Count committed bytes", hypothesis: "The committed README is measurable",
      baselineCommit: expect.stringMatching(/^[a-f0-9]{40,64}$/),
      allowedPaths: ["README.md"], allowedCommands: ["pilsner:source-bytes"],
      evaluator: { metricName: "bytes", targetValue: null },
    });
    const initial = await source.client.inspectExperiment(experiments[0].id);
    expect(initial.runs[0].status).toBe("kept");
    await writeFile(join(source.repo.path, "README.md"), "short\n");
    execFileSync("git", ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
      "commit", "-qm", "Shorten fixture", "--", "README.md"], { cwd: source.repo.path });
    await launch.click();
    await expect(page.getByText("bytes: 6 (v1)", { exact: true })).toBeVisible();
    await expect(page.getByText("Improved by 6", { exact: true })).toBeVisible();
    await page.getByRole("button", { name: "Compare run 1", exact: true }).click();
    await expect(page.getByText("Selected: 12", { exact: true })).toBeVisible();
    await expect(page.getByText("Review: Validated the committed README measurement", { exact: true })).toBeVisible();
    await expect(page.getByText("bytes: 12 (v1)", { exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: "Keep result", exact: true })).toHaveCount(1);
    await page.getByRole("textbox", { name: "Review reason" }).fill("Keep the baseline for the next test");
    await page.getByRole("button", { name: "Discard result", exact: true }).click();
    await expect(page.getByText("DISCARDED", { exact: true })).toBeVisible();
    const history = await source.client.inspectExperimentRun(experiments[0].id, initial.runs[0].id);
    expect(history.runs.map(run => run.status)).toEqual(["discarded", "kept"]);
    expect(history.metrics).toEqual(initial.metrics);
    expect(history.artifacts).toEqual(initial.artifacts);
    expect(history.metricHistory?.map(point => point.value)).toEqual(["6", "12"]);
    const other = await source.client.createExperiment({ ...experiments[0], id: "exp_" + randomUUID() });
    await expect(source.client.inspectExperimentRun(other.experiment.id, initial.runs[0].id))
      .rejects.toThrow("run does not belong to this experiment");
  } finally {
    await source.close();
  }
});
