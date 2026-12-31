import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { expect, metroTest } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startLoopbackDaemonRoute } from "../support/helpers/loopback-daemon-route";
import { buildAgentRoute } from "../support/helpers/mock-agent";
import { startSetupRelay } from "../support/helpers/onboarding";
import { createTempGitRepo } from "../support/helpers/workspace";

type Cleanup = (() => Promise<void>)[];
const input = { path: "measure.txt", content: "Same committed input on both measurement hosts.\n" };

async function startHost(label: string, cleanup: Cleanup, relayEndpoint?: string) {
  const repo = await createTempGitRepo("swarm-placement-", { files: [input] });
  cleanup.push(() => repo.cleanup());
  const daemon = await startIsolatedHostDaemon(label, {
    password: randomUUID(),
    ...(relayEndpoint ? { mutableRelay: { enabled: true, endpoint: relayEndpoint } } : {}),
  });
  cleanup.push(() => daemon.close());
  const client = await connectDaemonClient<DaemonClient>({
    port: daemon.port,
    clientIdPrefix: "selected-hosts-fixture",
  });
  cleanup.push(() => client.close());
  const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
  if (!workspace) throw new Error("Missing fixture workspace");
  return { label, client, daemon, repo, workspace };
}

async function offerMeasurement(
  binary: string,
  source: Awaited<ReturnType<typeof startHost>>,
  destination: Awaited<ReturnType<typeof startHost>>,
) {
  function cli(home: string, args: string[], stdin?: string) {
    return JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args], {
      input: stdin, encoding: "utf8", timeout: 20_000, stdio: ["pipe", "pipe", "pipe"],
    }));
  }
  const { invitation } = cli(destination.daemon.paseoHome, ["host", "invite", "--interact"]);
  const paired = cli(source.daemon.paseoHome, ["host", "pair", "--name", destination.label], invitation);
  expect(paired).toMatchObject({ id: destination.daemon.serverId, scope: "interact" });
  expect(typeof paired.device_id).toBe("string");
  const registration = (await source.client.listHosts()).hosts.find(host => host.serverId === destination.daemon.serverId);
  if (!registration) throw new Error("Missing paired registration");
  await source.client.updateHost(registration.registrationId, { label: destination.label });
  const grant = await destination.client.createCollaborationInvite(destination.workspace.id, "editor");
  const { membership } = await destination.client.acceptCollaborationInvite({
    invitation: grant.invitation, subjectId: paired.device_id, subjectKind: "device",
  });
  expect(membership).toMatchObject({
    workspaceId: destination.workspace.id, subjectId: paired.device_id, role: "editor",
  });
  const baselineCommit = execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: destination.repo.path, encoding: "utf8",
  }).trim();
  const now = new Date().toISOString();
  const { experiment } = await destination.client.createExperiment({
    id: `exp_${randomUUID()}`, workspaceId: destination.workspace.id, ownerId: "local-owner",
    title: `Measure committed bytes on ${destination.label}`,
    objective: "Measure the same committed input", hypothesis: "", baselineCommit,
    targetHostId: destination.daemon.serverId, topology: "local", allowedPaths: [input.path],
    allowedCommands: ["pilsner:source-bytes"], providerAllowlist: [],
    budget: { wallClockSeconds: 45, providerBudgetCents: 0, computeSeconds: 45, maxAttempts: 1, maxArtifactBytes: 65536 },
    evaluator: { command: "pilsner:source-bytes", metricName: "bytes", direction: "lowerIsBetter",
      targetValue: null, tolerance: null, version: "fixture-v1", protectedPaths: [] },
    createdAt: now, updatedAt: now,
  });
  const catalog = await source.client.listSwarmMeasurements(source.workspace.id, destination.daemon.serverId);
  expect(catalog).toMatchObject({
    serverId: destination.daemon.serverId, workspaceId: source.workspace.id,
    registrationId: registration.registrationId,
    items: [{ experimentId: experiment.id, workspaceId: destination.workspace.id,
      title: experiment.title, baselineCommit, binding: expect.stringMatching(/^[a-f0-9]{64}$/) }],
  });
  expect(catalog.items).toHaveLength(1);
  return { ...destination, experiment, membership, pairedDeviceId: paired.device_id as string,
    registrationId: registration.registrationId, binding: catalog.items[0].binding };
}

metroTest.use({ actionTimeout: 10_000 });

for (const width of [390, 1440]) {
metroTest(`pins selected hosts and releases their join only after both reviews at ${width}px`, async ({ page, baseURL }, info) => {
  const binary = process.env.PILSNER_E2E_BINARY;
  metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires three isolated Rust hosts and a loopback relay");
  metroTest.setTimeout(180_000);
  const cleanup: Cleanup = [];
  try {
    const relay = await startSetupRelay(binary!);
    cleanup.push(() => relay.stop());
    const source = await startHost("Source lab", cleanup);
    const first = await startHost("North lab", cleanup, relay.endpoint);
    const second = await startHost("South lab", cleanup, relay.endpoint);
    expect(new Set([source.daemon.serverId, first.daemon.serverId, second.daemon.serverId]).size).toBe(3);
    expect(new Set([source.workspace.id, first.workspace.id, second.workspace.id]).size).toBe(3);
    const north = await offerMeasurement(binary!, source, first);
    const south = await offerMeasurement(binary!, source, second);
    expect(north.registrationId).not.toBe(south.registrationId);
    expect(north.binding).not.toBe(south.binding);

    const agent = await source.client.createAgent({
      provider: "mock", cwd: source.repo.path, workspaceId: source.workspace.id, title: "Source fixture workspace",
    });
    const route = await startLoopbackDaemonRoute(source.daemon.port, "http://localhost:" + process.env.E2E_METRO_PORT);
    cleanup.push(() => route.close());
    const record = buildSeededHost({
      serverId: source.daemon.serverId, endpoint: route.endpoint, label: source.label, nowIso: new Date().toISOString(),
    });
    await page.setViewportSize({ width, height: 920 });
    await page.routeWebSocket(/:(6767)\b/, socket => socket.close());
    await page.addInitScript(host => {
      localStorage.setItem("@pilsner:e2e", "1");
      localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([host]));
      localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
    }, record);
    await page.goto(new URL(buildAgentRoute(source.workspace.id, agent.id, source.daemon.serverId), baseURL!).toString());
    await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
    await page.getByTestId("workspace-header-swarms").click();

    const panel = page.getByRole("dialog").filter({ hasText: "Coordinate agent work" });
    const button = (name: string) => panel.getByRole("button", { name, exact: true });
    const field = (name: string) => panel.getByRole("textbox", { name, exact: true });
    async function chooseBoth(topology: "selected hosts" | "host pool") {
      await button(`New node topology: ${topology}`).click();
      await button("Choose measurements").click();
      for (const offer of [north, south]) {
        await button(`Choose paired host ${offer.label}`).click();
        await button(`Select ${offer.experiment.title} from ${offer.label}`).click();
      }
    }
    async function expectNoExecution() {
      for (const offer of [north, south]) {
        const state = await offer.client.inspectExperiment(offer.experiment.id);
        expect(state.runs).toEqual([]);
        expect(state.attempts).toEqual([]);
      }
    }
    const drafts = async () => (await source.client.listSwarms(source.workspace.id)).swarms;

    await field("Swarm name").fill("Selected hosts and pool review");
    await field("Provider budget").fill("0");
    await button("Remove 1. Analyze task").click();
    await button("Remove 1. Implement changes").click();
    await field("Node 1 name").fill("Local join");
    await chooseBoth("selected hosts");
    await button("Review selected hosts").click();
    await expect(button("Add 2 pinned steps")).toBeEnabled();
    const identifiers = button(`Identifiers for North lab (${north.daemon.serverId.slice(-8)})`);
    await identifiers.focus();
    await page.keyboard.press("Enter");
    await expect(panel.getByText("Registration: " + north.registrationId, { exact: false })).toBeVisible();
    await identifiers.click();
    expect(await drafts()).toEqual([]);
    await expectNoExecution();
    await page.screenshot({ path: info.outputPath("selected-hosts-review.png") });
    await button("Add 2 pinned steps").click();
    await expect(panel.getByRole("heading", { name: "Draft graph · 3 nodes" })).toBeVisible();
    await button("Choose prerequisites for 1. Local join").click();
    for (const [index, offer] of [north, south].entries()) {
      const name = `${index + 2}. ${offer.experiment.title} prerequisite for 1. Local join`;
      await panel.getByRole("checkbox", { name, exact: true }).click();
    }
    await button("Choose prerequisites for 1. Local join").click();

    await chooseBoth("host pool");
    await button("Review host pool").click();
    await expect(button("Add recommended step")).toBeEnabled();
    const bounds = await button("Add recommended step").boundingBox();
    expect(bounds && bounds.x >= 0 && bounds.x + bounds.width <= width).toBe(true);
    expect(await drafts()).toEqual([]);
    await expectNoExecution();
    await page.screenshot({ path: info.outputPath("host-pool-review.png") });
    await button("Add recommended step").click();
    await expect(panel.getByRole("heading", { name: "Draft graph · 4 nodes" })).toBeVisible();
    await field("Node 4 name").fill("Pool alternative");
    await button("Create visual DAG").click();

    await expect.poll(async () => (await drafts()).length).toBe(1);
    const [swarm] = await drafts();
    const [join, ...measurements] = swarm.nodes;
    expect(join).toMatchObject({ title: "Local join", topology: "local" });
    expect(measurements).toHaveLength(3);
    expect(join.dependsOn).toEqual(measurements.slice(0, 2).map(node => node.id));
    const pin = (offer: typeof north) => ({
      kind: "experiment", topology: "pairedHosts", hostId: offer.daemon.serverId,
      experimentId: offer.experiment.id, riskClass: "r2", maxAttempts: 1, reservedCents: 0,
      dependsOn: [], requiredArtifacts: [],
      pairedMeasurement: { workspaceId: offer.workspace.id, registrationId: offer.registrationId, binding: offer.binding },
    });
    expect(measurements.slice(0, 2)).toEqual(expect.arrayContaining([
      expect.objectContaining(pin(north)), expect.objectContaining(pin(south)),
    ]));
    // Both candidates have one existing draft pin and zero reserved provider cost.
    const winner = north.daemon.serverId < south.daemon.serverId ? north : south;
    expect(measurements[2]).toMatchObject(pin(winner));
    expect(new Set(measurements.map(node => node.id)).size).toBe(3);
    const saved = await source.client.inspectSwarm(swarm.id);
    expect(saved.runs).toEqual([]);
    expect(saved.attempts).toEqual([]);
    await expectNoExecution();

    await expect(button("Run")).toBeDisabled();
    await button("Allow workflow hosts").click();
    await button("Save policy").click();
    const inspect = () => source.client.inspectSwarm(swarm.id);
    await expect.poll(async () => (await inspect()).policy.hostAllowlist).toEqual([
      source.daemon.serverId, north.daemon.serverId, south.daemon.serverId,
    ]);
    await button("Run").click();
    const status = async (id: string) => (await inspect()).attempts.find(a => a.nodeId === id)?.status;
    await expect.poll(() => status(measurements[2].id)).toBe("queued");
    await expectNoExecution();
    for (const offer of [north, south]) {
      await button("Run paired measurement " + offer.experiment.title).click();
      await button("Confirm measurement on selected host").click();
      await expect.poll(async () => (await offer.client.inspectExperiment(offer.experiment.id)).runs[0]?.status,
        { timeout: 20_000 }).toBe("paused");
    }
    for (const [index, offer] of [north, south].entries()) {
      const ledger = await offer.client.inspectExperiment(offer.experiment.id);
      expect(ledger.runs).toHaveLength(1);
      expect(ledger.attempts).toHaveLength(1);
      expect(ledger.metrics).toMatchObject([{ value: String(Buffer.byteLength(input.content)), name: "bytes" }]);
      await offer.client.decideExperiment({
        runId: ledger.runs[0].id, decision: "keep", idempotencyKey: randomUUID(), reason: "Confirmed the pinned file size",
      });
      await expect.poll(() => status(measurements[index].id), { timeout: 20_000 }).toBe("waiting_evidence");
      expect(await status(join.id)).toBeUndefined();
      await button("Review evidence for " + offer.experiment.title).click();
      await button("Record evaluation for " + offer.experiment.title).click();
      await field("Evaluation rubric").fill("Compare the byte count on each selected destination");
      await field("Evaluation reason").fill("Matches the committed measurement input");
      await button("Pass evaluation").click();
      await expect.poll(() => status(measurements[index].id)).toBe("completed");
      if (index === 0) expect(await status(join.id)).toBeUndefined();
    }
    await expect.poll(() => status(join.id)).toBe("queued");
    expect(await status(measurements[2].id)).toBe("queued");
    await button("Cancel run").click();
    await button("Confirm cancellation").click();
    await expect.poll(async () => (await inspect()).runs[0]?.status).toBe("canceled");

    await north.client.revokeCollaborationMembership({
      workspaceId: north.workspace.id, subjectId: north.pairedDeviceId, expectedRevision: north.membership.revision,
    });
    // Removing the last Editor grant for this device removes catalog access itself.
    await expect(source.client.listSwarmMeasurements(source.workspace.id, north.daemon.serverId))
      .rejects.toMatchObject({ name: "DaemonRpcError", requestType: "workspace.swarm.measurements.request",
        code: "swarm_request_refused" });
    expect((await source.client.listSwarmMeasurements(source.workspace.id, south.daemon.serverId)).items)
      .toMatchObject([{ experimentId: south.experiment.id, binding: south.binding }]);
    for (const offer of [north, south]) {
      const ledger = await offer.client.inspectExperiment(offer.experiment.id);
      expect(ledger.runs).toMatchObject([{ status: "kept", attemptCount: 1 }]);
    }
  } finally {
    const errors: unknown[] = [];
    for (const close of cleanup.reverse()) {
      try { await close(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, "Could not clean up selected-host fixtures");
  }
});
}
