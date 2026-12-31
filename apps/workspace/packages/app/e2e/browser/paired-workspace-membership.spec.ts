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

metroTest("reviews and changes a paired device role from Share workspace", async ({ page, baseURL }, info) => {
  const binary = process.env.PILSNER_E2E_BINARY;
  metroTest.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires isolated Rust hosts and a loopback relay");
  metroTest.setTimeout(120_000);
  const cleanup: Array<() => Promise<void>> = [];
  try {
    const relay = await startSetupRelay(binary!);
    cleanup.push(() => relay.stop());
    const owner = await startIsolatedHostDaemon("paireditor-owner", {
      password: randomUUID(),
      mutableRelay: { enabled: true, endpoint: relay.endpoint },
    });
    cleanup.push(() => owner.close());
    const device = await startIsolatedHostDaemon("paireditor-device", { password: randomUUID() });
    cleanup.push(() => device.close());
    const client = await connectDaemonClient<DaemonClient>({ port: owner.port, clientIdPrefix: "paired-membership" });
    cleanup.push(() => client.close());
    const route = await startLoopbackDaemonRoute(owner.port, "http://localhost:" + process.env.E2E_METRO_PORT);
    cleanup.push(() => route.close());
    const repo = await createTempGitRepo("paired-membership-");
    cleanup.push(() => repo.cleanup());
    const { workspace } = await client.createWorkspace({ source: { kind: "directory", path: repo.path } });
    if (!workspace) throw new Error("Missing isolated workspace");
    const agent = await client.createAgent({ provider: "mock", cwd: repo.path, workspaceId: workspace.id, title: "Review access" });
    const cli = (home: string, args: string[], input?: string) => JSON.parse(execFileSync(binary!, ["--home", home, "--json", ...args], {
      input, encoding: "utf8", timeout: 20_000, stdio: ["pipe", "pipe", "pipe"],
    }));
    const { invitation } = cli(owner.paseoHome, ["host", "invite", "--interact"]);
    const paired = cli(device.paseoHome, ["host", "pair", "--name", "Fixture Tablet"], invitation);
    expect(paired.scope).toBe("interact");

    const record = buildSeededHost({ serverId: owner.serverId, endpoint: route.endpoint, label: "Fixture owner", nowIso: new Date().toISOString() });
    await page.setViewportSize({ width: 390, height: 920 });
    await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
    await page.addInitScript((host) => {
      localStorage.setItem("@pilsner:e2e", "1");
      localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([host]));
      localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
    }, record);
    await page.goto(new URL(buildAgentRoute(workspace.id, agent.id, owner.serverId), baseURL!).toString());
    await page.getByTestId("workspace-header-menu-trigger").filter({ visible: true }).click();
    await page.getByTestId("workspace-header-collaboration").click();
    const panel = page.getByText("People in this workspace", { exact: true });
    await expect(panel).toBeVisible();
    const action = (name: string) => page.getByRole("button", { name, exact: true });
    await expect(action("Close collaboration panel")).toBeInViewport({ ratio: 1 });
    await action("Review Admin access").click();
    await expect(page.getByText("Confirm workspace access change")).toBeVisible();
    await expect(page.getByText(/Device: Fixture Tablet/)).toBeVisible();
    await expect(page.getByText(/Workspace: /)).toBeVisible();
    await expect(page.getByText(repo.path, { exact: true })).toBeVisible();
    await expect(page.getByText("New role: Admin")).toBeVisible();
    await expect(page.getByText(/export promoted shared notes. Workspace-local notes stay private/)).toBeVisible();
    await action("Confirm Admin access").scrollIntoViewIfNeeded();
    await expect(action("Confirm Admin access")).toBeInViewport({ ratio: 1 });
    await page.screenshot({ path: info.outputPath("review-device.png") });
    await action("Cancel").click();
    expect((await client.getCollaborationSnapshot(workspace.id)).memberships).toEqual([]);
    await action("Review Admin access").click();
    await action("Confirm Admin access").click();
    await expect(page.getByText("Admin access saved.")).toBeVisible();
    expect((await client.getCollaborationSnapshot(workspace.id)).memberships).toEqual([
      expect.objectContaining({ subjectId: paired.device_id, subjectKind: "device", role: "admin", revoked: false }),
    ]);
    await action("Downgrade to Editor").click();
    await expect(page.getByText("New role: Editor")).toBeVisible();
    await action("Confirm Editor access").click();
    await expect(page.getByText("Editor access saved.")).toBeVisible();
    await action("Review revocation").click();
    await expect(page.getByText("New role: None (revoke access)")).toBeVisible();
    await action("Confirm revocation").click();
    await expect(page.getByText("Workspace access revoked.")).toBeVisible();
    expect((await client.getCollaborationSnapshot(workspace.id)).memberships[0]).toMatchObject({ revoked: true });
    await expect(page.getByText(/Editor access revoked/)).toBeVisible();
    await expect(page.getByText(paired.device_id, { exact: true })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath("access-revoked.png") });
  } finally {
    for (const close of cleanup.reverse()) await close();
  }
});
