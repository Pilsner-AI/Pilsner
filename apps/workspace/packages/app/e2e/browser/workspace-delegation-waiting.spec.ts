import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { test, expect } from "../support/fixtures";
import { openAgentRoute, seedMockAgentWorkspace } from "../support/helpers/mock-agent";
import { getServerId } from "../support/helpers/server-id";

test("a caller's tab and sidebar count update as local workers report", async ({ page }) => {
  const binary = process.env.PILSNER_E2E_BINARY;
  const home = process.env.E2E_PASEO_HOME;
  test.skip(!binary || !home, "Requires the local Rust host");
  if (!binary || !home) throw new Error("Missing isolated Rust host");
  const lead = await seedMockAgentWorkspace({
    repoPrefix: "delegation-waiting-",
    title: "Lead awaiting workers",
  });
  const workers = new Set<string>();
  try {
    await openAgentRoute(page, lead);
    const waiting = page.getByLabel("Agent waiting", { exact: true }).first();
    const count = page.getByTestId(
      `sidebar-workspace-waiting-count-${getServerId()}:${lead.workspaceId}`,
    );
    await expect(waiting).toHaveCount(0);
    await expect(count).toHaveCount(0);

    for (let i = 1; i <= 2; i += 1) {
      const { stdout } = await promisify(execFile)(
        binary,
        [
          "--home", home, "--json", "rpc", "mcp.agent.create",
          JSON.stringify({
            workspace: lead.workspaceId,
            agent: lead.agentId,
            args: {
              title: `Worker ${i}`,
              provider: "mock/one-minute-stream",
              settings: { modeId: "load-test" },
              initialPrompt: `Report from worker ${i}`,
              notifyOnFinish: true,
            },
          }),
        ],
        { cwd: lead.cwd, timeout: 15_000 },
      );
      const result = JSON.parse(stdout);
      expect(result).toMatchObject({ agentId: expect.any(String), parentAgentId: lead.agentId });
      workers.add(result.agentId);
      await lead.client.waitForAgentUpsert(result.agentId, (agent) => agent.status === "running");
      await expect(waiting).toBeVisible();
      await expect(count).toHaveText(String(i));
    }

    for (const id of workers) {
      await lead.client.cancelAgent(id);
      workers.delete(id);
      if (workers.size) {
        await expect(count).toHaveText(String(workers.size));
      }
    }
    await expect(count).toHaveCount(0);
    await expect(waiting).toHaveCount(0);
  } finally {
    await Promise.allSettled([...workers].map((id) => lead.client.cancelAgent(id)));
    await lead.cleanup();
  }
});
