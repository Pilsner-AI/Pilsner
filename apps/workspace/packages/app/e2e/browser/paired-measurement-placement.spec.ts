import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { Page } from "@playwright/test";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { startSetupRelay } from "../support/helpers/onboarding";
import { createTempGitRepo } from "../support/helpers/workspace";

type Cleanup = (() => Promise<void>)[];

async function startHost(label: string, cleanup: Cleanup, relayEndpoint?: string) {
  const repo = await createTempGitRepo("paired-measurement-");
  cleanup.push(() => repo.cleanup());
  const daemon = await startIsolatedHostDaemon(label, {
    password: randomUUID(),
    ...(relayEndpoint ? { mutableRelay: { enabled: true, endpoint: relayEndpoint } } : {}),
  });
  cleanup.push(() => daemon.close());
  const client = await connectDaemonClient<DaemonClient>({ port: daemon.port, clientIdPrefix: "measurement-fixture" });
  cleanup.push(() => client.close());
  const route = await startLoopbackDaemonRoute(daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
  cleanup.push(() => route.close());
  const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
  if (!workspace) throw new Error("Missing isolated workspace");
  const agent = await client.createAgent({ provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: `${label} workspace` });
  const record = buildSeededHost({ serverId: daemon.serverId, endpoint: route.endpoint, label, nowIso: new Date().toISOString() });
  return { client, daemon, repo, workspace, record, route, agent };
}

async function visitWorkspace(page: Page, host: Awaited<ReturnType<typeof startHost>>, baseURL: string) {
  await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
  await page.addInitScript(record => {
    localStorage.setItem("@pilsner:e2e", "1");
    localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
    localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
  }, host.record);
  await page.goto(new URL(buildAgentRoute(host.workspace.id, host.agent.id, host.daemon.serverId), baseURL).toString());
}

async function pairedHosts(binary: string, cleanup: Cleanup) {
  const relay = await startSetupRelay(binary);
  cleanup.push(() => relay.stop());
  const source = await startHost("Source lab", cleanup);
  const target = await startHost("Destination lab", cleanup, relay.endpoint);
  expect(source.workspace.id).not.toBe(target.workspace.id);
  const cli = (home: string, args: string[], input?: string) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
    input, encoding: "utf8", timeout: 20_000, stdio: ["pipe", "pipe", "pipe"],
  }));
  const { invitation } = cli(target.daemon.paseoHome, ["host", "invite", "--interact"]);
  const paired = cli(source.daemon.paseoHome, ["host", "pair", "--name", "Destination lab"], invitation);
  expect(paired.id === target.daemon.serverId && paired.scope === "interact" && typeof paired.device_id === "string").toBe(true);
  const { hosts } = await source.client.listHosts();
  const registration = hosts.find(host => host.serverId === target.daemon.serverId);
  if (!registration) throw new Error("Missing the paired destination registration");
  await source.client.updateHost(registration.registrationId, { label: "Destination lab" });
  const grant = await target.client.createCollaborationInvite(target.workspace.id, "editor");
  const { membership } = await target.client.acceptCollaborationInvite({
    invitation: grant.invitation, subjectId: paired.device_id, subjectKind: "device",
  });
  expect(membership).toMatchObject({ workspaceId: target.workspace.id, subjectId: paired.device_id, role: "editor" });
  return { source, target, registration };
}

const title = "Destination Rust measurement";
const followUp = "Source follow-up";
metroTest.use({ actionTimeout: 10_000 });

for (const width of [390, 1440]) {
  metroTest(`pins a paired measurement and releases its dependent after destination Keep and source review at ${width}px`, async ({ page, browser, baseURL }, info) => {
    const binary = process.env.PILSNER_E2E_BINARY;
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires two isolated Rust hosts and a loopback relay");
    metroTest.setTimeout(120_000);
    const cleanup: Cleanup = [];
    const viewport = { width, height: 920 };
    try {
      const { source, target, registration } = await pairedHosts(binary!, cleanup);

      const baseline = execFileSync("git", ["rev-parse", "HEAD"], { cwd: target.repo.path, encoding: "utf8" }).trim();
      const fixtureBytes = (await readFile(join(target.repo.path, "README.md"))).byteLength;
      const now = new Date().toISOString();
      const { experiment } = await target.client.createExperiment({
        id: `exp_${randomUUID()}`, workspaceId: target.workspace.id, ownerId: "local-owner", title,
        objective: "Measure the committed README", hypothesis: "", baselineCommit: baseline,
        targetHostId: target.daemon.serverId, topology: "local", allowedPaths: ["README.md"],
        allowedCommands: ["pilsner:source-bytes"], providerAllowlist: [],
        budget: { wallClockSeconds: 45, providerBudgetCents: 0, computeSeconds: 45, maxAttempts: 1, maxArtifactBytes: 65536 },
        evaluator: { command: "pilsner:source-bytes", metricName: "bytes", direction: "lowerIsBetter",
          targetValue: null, tolerance: null, version: "fixture-v1", protectedPaths: [] },
        createdAt: now, updatedAt: now,
      });

      await page.setViewportSize(viewport);
      // The source browser can contact only its own owner endpoint. The Rust host does the paired dispatch.
      await page.routeWebSocket(`ws://${target.route.endpoint}/ws`, socket => socket.close());
      await visitWorkspace(page, source, baseURL!);
      const sourceMenu = page.getByTestId("workspace-header-menu-trigger").filter({ visible: true });
      await sourceMenu.click();
      await page.getByTestId("workspace-header-swarms").click();
      const swarmPanel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
      const action = (name: string) => swarmPanel.getByRole("button", { name, exact: true });
      const field = (name: string) => swarmPanel.getByRole("textbox", { name, exact: true });
      await field("Swarm name").fill("Cross-host fixture workflow");
      await field("Provider budget").fill("0");
      await action("Remove 1. Analyze task").click();
      await action("Remove 1. Implement changes").click();
      await field("Node 1 name").fill(followUp);
      await action("Add paired measurement node").click();
      await action("Choose paired host Destination lab").click();
      await expect(swarmPanel.getByText(new RegExp(`Baseline ${baseline.slice(0, 12)}`))).toBeVisible();
      await action(`Add ${title} from Destination lab`).click();
      await action(`Choose prerequisites for 1. ${followUp}`).click();
      await swarmPanel.getByRole("checkbox", { name: `2. ${title} prerequisite for 1. ${followUp}` }).click();
      await action("Create visual DAG").click();

      await expect(action("Allow workflow hosts")).toBeEnabled();
      const { swarms } = await source.client.listSwarms(source.workspace.id);
      expect(swarms).toHaveLength(1);
      const [swarm] = swarms;
      expect(swarm.evaluatorRequired).toBe(true);
      const [dependent, measurement] = swarm.nodes;
      expect(swarm.nodes).toHaveLength(2);
      expect(dependent.dependsOn).toEqual([measurement.id]);
      expect(measurement).toMatchObject({ kind: "experiment", topology: "pairedHosts", hostId: target.daemon.serverId,
        experimentId: experiment.id, riskClass: "r2", maxAttempts: 1, reservedCents: 0, requiredArtifacts: [],
        pairedMeasurement: { workspaceId: target.workspace.id, registrationId: registration.registrationId, binding: expect.stringMatching(/^[a-f0-9]{64}$/) } });
      await expect(action("Run")).toBeDisabled();
      await action("Allow workflow hosts").click();
      await expect(action("Run")).toBeDisabled();
      await action("Save policy").click();
      await expect.poll(async () => (await source.client.inspectSwarm(swarm.id)).policy.hostAllowlist).toEqual([
        source.daemon.serverId, target.daemon.serverId,
      ]);
      await action("Run").click();

      const ledger = () => target.client.inspectExperiment(experiment.id);
      const state = () => source.client.inspectSwarm(swarm.id);
      const run = action(`Run paired measurement ${title}`);
      const confirm = action("Confirm measurement on selected host");
      const measureCard = swarmPanel.getByRole("heading", { name: title, exact: true }).locator("../..");
      await run.click();
      await expect(swarmPanel.getByText(new RegExp(`Start ${title} on Destination lab`))).toBeVisible();
      await confirm.scrollIntoViewIfNeeded();
      const bounds = await measureCard.boundingBox();
      const confirmation = await confirm.boundingBox();
      if (!bounds || !confirmation) throw new Error("Missing confirmation bounds");
      expect(confirmation.x + confirmation.width).toBeLessThanOrEqual(bounds.x + bounds.width);
      await page.screenshot({ path: info.outputPath(`confirm-${width}.png`) });
      await action("Leave measurement queued").click();
      await expect(confirm).toHaveCount(0);
      expect((await state()).attempts).toMatchObject([{ nodeId: measurement.id, status: "queued" }]);
      expect((await ledger()).runs).toEqual([]);

      await run.click();
      await confirm.click();
      await expect.poll(async () => (await ledger()).runs[0]?.status, { timeout: 20_000 }).toBe("paused");
      expect((await state()).attempts).toMatchObject([{ nodeId: measurement.id, status: "running" }]);
      await expect(measureCard.getByText(/Ready for review\. Open Research on Destination lab/)).toBeVisible();
      await expect(measureCard.getByText(/Kept on Destination lab/)).toHaveCount(0);
      await action(`Review evidence for ${title}`).click();
      await expect(measureCard.getByRole("button", { name: `Record evaluation for ${title}`, exact: true })).toHaveCount(0);
      expect((await ledger()).runs).toMatchObject([{ status: "paused", attemptCount: 1, baselineCommit: baseline }]);
      expect((await ledger()).attempts).toHaveLength(1);

      const reviewContext = await browser.newContext({ viewport });
      cleanup.push(() => reviewContext.close());
      const review = await reviewContext.newPage();
      await visitWorkspace(review, target, baseURL!);
      await review.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
      await review.getByTestId("workspace-header-experiments").click();
      await expect(review.getByRole("button", { name: "Close experiments" })).toBeInViewport({ ratio: 1 });
      await expect(review.getByRole("heading", { name: title, exact: true })).toBeVisible();
      await expect(review.getByText("Review measurement", { exact: true })).toBeVisible();
      await expect(review.getByText(/^Attempts 1 of 1 /)).toHaveCount(1);
      await expect(review.getByText(`bytes: ${fixtureBytes} (fixture-v1)`, { exact: true })).toBeVisible();
      await expect(review.getByText("Run baseline: " + baseline, { exact: true })).toBeVisible();
      const keep = review.getByRole("button", { name: "Keep result", exact: true });
      await expect(keep).toBeDisabled();
      await review.getByRole("textbox", { name: "Review reason", exact: true }).fill("Verified the one committed-source measurement on the destination.");
      await keep.scrollIntoViewIfNeeded();
      await review.screenshot({ path: info.outputPath(`review-${width}.png`) });
      await keep.click();
      await expect(review.getByText("KEPT", { exact: true })).toBeVisible();
      await expect.poll(async () => (await state()).attempts.map(({ nodeId, status }) => ({ nodeId, status })), { timeout: 20_000 })
        .toEqual([{ nodeId: measurement.id, status: "waiting_evidence" }]);
      await expect(measureCard.getByText(new RegExp("Kept on Destination lab .+: " + fixtureBytes + " bytes"))).toBeVisible();
      await expect(measureCard.getByText(/Record the workflow evaluation here/)).toBeVisible();
      await action(`Record evaluation for ${title}`).click();
      await field("Evaluation rubric").fill("Committed source measurement");
      await field("Evaluation reason").fill("Confirmed the destination kept the expected README byte count.");
      const pass = action("Pass evaluation");
      await pass.scrollIntoViewIfNeeded();
      await page.screenshot({ path: info.outputPath(`source-review-${width}.png`) });
      await pass.click();
      await expect.poll(async () => Object.fromEntries((await state()).attempts.map(attempt => [attempt.nodeId, attempt.status])), { timeout: 20_000 }).toEqual({
        [measurement.id]: "completed", [dependent.id]: "queued",
      });
      const followUpCard = swarmPanel.getByRole("heading", { name: followUp, exact: true }).locator("../..");
      await expect(followUpCard.getByText("queued", { exact: true })).toBeVisible();
      await followUpCard.scrollIntoViewIfNeeded();
      await page.screenshot({ path: info.outputPath(`released-${width}.png`) });
      expect((await ledger()).runs).toMatchObject([{ status: "kept", attemptCount: 1 }]);
      expect((await ledger()).attempts).toHaveLength(1);
    } finally {
      const failures: unknown[] = [];
      for (const close of cleanup.reverse()) {
        try { await close(); } catch (error) { failures.push(error); }
      }
      if (failures.length > 0) throw new AggregateError(failures, "Failed to clean up isolated measurement fixtures");
    }
  });
}

for (const width of [390, 1440]) {
  metroTest(`paired agent: both owners confirm before the source releases a dependent at ${width}px`, async ({ page, browser, baseURL }, info) => {
    const binary = process.env.PILSNER_E2E_BINARY;
    metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires isolated hosts and a loopback relay");
    metroTest.setTimeout(120_000);
    const cleanup: Cleanup = [];
    const viewport = { width, height: 920 };
    try {
      const { source, target } = await pairedHosts(binary!, cleanup);
      await page.setViewportSize(viewport);
      const context = await browser.newContext({ viewport });
      cleanup.push(() => context.close());
      const local = await context.newPage();
      async function open(panelPage: Page, host: typeof target, other: typeof source) {
        await panelPage.routeWebSocket(`ws://${other.route.endpoint}/ws`, socket => socket.close());
        await visitWorkspace(panelPage, host, baseURL!);
        await panelPage.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
        await panelPage.getByTestId("workspace-header-swarms").click();
        const panel = panelPage.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
        const button = (name: string) => panel.getByRole("button", { name, exact: true });
        const field = (name: string) => panel.getByRole("textbox", { name, exact: true });
        return { panel, button, field };
      }
      const destination = await open(local, target, source);
      const prompt = "Read the release notes in this workspace.";
      const name = "Review local release";
      await destination.field("Swarm name").fill(name);
      await destination.button("Use local agent offer template").click();
      await destination.button("Assign Destination lab workspace to 1. Review").click();
      await destination.field("Work instructions for 1. Review").fill(prompt);
      await destination.panel.getByRole("checkbox", { name: "Require a workflow evaluation" }).click();
      await destination.button("Create visual DAG").click();
      await destination.button("Allow paired agent requests").click();
      await destination.button("Save policy").click();
      const offer = (await target.client.listSwarms(target.workspace.id)).swarms[0];
      const targetState = () => target.client.inspectSwarm(offer.id);
      await expect.poll(async () => (await targetState()).policy.allowPairedAgentRequests).toBe(true);
      const origin = await open(page, source, target);
      await origin.field("Swarm name").fill("Review from another machine");
      await origin.button("Remove 1. Analyze task").click();
      await origin.button("Remove 1. Implement changes").click();
      await origin.field("Node 1 name").fill(followUp);
      await origin.button("Add paired agent node").click();
      await origin.button("Choose paired host Destination lab").click();
      await origin.button(`Add ${name} from Destination lab`).click();
      await origin.button(`Choose prerequisites for 1. ${followUp}`).click();
      await origin.panel.getByRole("checkbox", { name: `2. ${name} prerequisite for 1. ${followUp}` }).click();
      await origin.button("Create visual DAG").click();
      await origin.button("Allow paired agent hosts").click();
      await origin.button("Allow provider mock").click();
      await origin.button("Save policy").click();
      await origin.button("Run").click();
      const workflow = (await source.client.listSwarms(source.workspace.id)).swarms[0];
      const state = () => source.client.inspectSwarm(workflow.id);
      expect(JSON.stringify(workflow)).not.toContain(prompt);
      const ask = origin.button(`Request agent work for ${name}`);
      await ask.click();
      await origin.button("Show exact identifiers").click();
      await expect(origin.panel.getByText(`Destination host: ${target.daemon.serverId}`, { exact: true })).toBeVisible();
      await origin.button("Go back").click();
      await expect(ask).toBeFocused();
      expect((await targetState()).runs).toHaveLength(0);
      await ask.click();
      await origin.button("Send agent request").scrollIntoViewIfNeeded();
      await page.screenshot({ path: info.outputPath(`agent-source-${width}.png`) });
      await origin.button("Send agent request").click();
      const review = destination.button("Review local dispatch for Review");
      await expect(review).toBeVisible({ timeout: 20_000 });
      await review.click();
      await expect(destination.panel.getByText(prompt, { exact: true })).toBeVisible();
      await destination.button("Go back").click();
      expect((await targetState()).attempts).toMatchObject([{ status: "queued" }]);
      await review.click();
      await destination.button("Confirm local dispatch").scrollIntoViewIfNeeded();
      await local.screenshot({ path: info.outputPath(`agent-destination-${width}.png`) });
      await destination.button("Confirm local dispatch").click();
      await expect.poll(async () => (await targetState()).runs[0]?.status, { timeout: 25_000 }).toBe("completed");
      await expect(destination.button("Stop offering agent workflow")).toBeEnabled({ timeout: 12_000 });
      await expect.poll(async () => (await state()).attempts[0]?.status, { timeout: 20_000 }).toBe("waiting_evidence");
      await expect(origin.panel.getByText("The destination reported completion.")).toBeVisible();
      expect(JSON.stringify(await state())).not.toContain(prompt);
      await origin.button(`Review evidence for ${name}`).click();
      await origin.button(`Record evaluation for ${name}`).click();
      await origin.field("Evaluation rubric").fill("Remote completion");
      await origin.field("Evaluation reason").fill("Verified the destination completed the reviewed request.");
      await origin.button("Pass evaluation").click();
      await expect.poll(async () => (await state()).attempts.map(item => item.status).sort()).toEqual(["completed", "queued"]);
      await page.screenshot({ path: info.outputPath(`agent-join-${width}.png`) });
      await destination.button("Stop offering agent workflow").click();
      await destination.button("Save policy").click();
      await expect.poll(async () => (await source.client.listSwarmAgents(source.workspace.id, target.daemon.serverId)).items).toEqual([]);
    } finally {
      const errors: unknown[] = [];
      for (const close of cleanup.reverse()) {
        try { await close(); } catch (error) { errors.push(error); }
      }
      if (errors.length) throw new AggregateError(errors, "Could not clean up paired hosts");
    }
  });
}
