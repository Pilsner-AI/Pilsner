import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { Page } from "@playwright/test";
import { buildAgentRoute } from "./mock-agent";
import { buildSeededHost } from "./daemon-registry";
import { connectDaemonClient } from "./daemon-client-loader";
import { startIsolatedHostDaemon } from "./isolated-host-daemon";
import { startLoopbackDaemonRoute } from "./loopback-daemon-route";
import type { SeedDaemonClient } from "./seed-client";
import { createTempGitRepo } from "./workspace";

export async function startAcpVendorHost(
  provider: string,
  profile: Record<string, unknown>,
  environment: NodeJS.ProcessEnv,
  config: Record<string, unknown> = {},
) {
  if (process.env.PILSNER_OFFLINE !== "1") throw new Error("Run vendor fixtures in the offline launcher");
  const repo = await createTempGitRepo(`browser-${provider}-checkout-`);
  let daemon: Awaited<ReturnType<typeof startIsolatedHostDaemon>> | undefined;
  let route: Awaited<ReturnType<typeof startLoopbackDaemonRoute>> | undefined;
  type Client = SeedDaemonClient & Pick<DaemonClient, "getProvidersSnapshot" | "listProviderModels" | "refreshProvidersSnapshot">;
  let client: Client | undefined;
  async function close() {
    try {
      await route?.close();
      await client?.close();
      await daemon?.close();
    } finally {
      await repo.cleanup();
    }
  }
  try {
    const host = await startIsolatedHostDaemon(`${provider}-vendor`, {
      environment,
      config: {
        ...config,
        providers: {
          ...Object.fromEntries(["claude", "codex", "copilot", "opencode", "pi", "omp"].map(
            (id) => [id, { disabled: true }],
          )),
          [provider]: { ...profile, env: environment },
        },
      },
    });
    daemon = host;
    const seed = await connectDaemonClient<Client>({ port: host.port, clientIdPrefix: `${provider}-vendor` });
    client = seed;
    const created = await seed.createWorkspace({ source: { kind: "directory", path: repo.path } });
    if (!created.workspace) throw new Error(created.error ?? "Fixture has no workspace");
    const workspace = created.workspace;
    const proxy = await startLoopbackDaemonRoute(host.port, `http://localhost:${process.env.E2E_METRO_PORT}`);
    route = proxy;

    const record = buildSeededHost({
      serverId: host.serverId, endpoint: proxy.endpoint, nowIso: new Date().toISOString(),
    });
    async function seedBrowser(page: Page) {
      await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
      await page.addInitScript((host) => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([host]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, record);
    }
    return {
      cwd: repo.path, home: host.paseoHome, client: seed, workspace, serverId: host.serverId, close, seedBrowser,
      async openAgent(page: Page, id: string) {
        await seedBrowser(page);
        await page.goto(buildAgentRoute(workspace.id, id, host.serverId));
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
