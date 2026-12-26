import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import path from "node:path";
import { expect } from "@playwright/test";
import { z } from "zod";
import type { SeedDaemonClient } from "./seed-client";

type WaitingAgent = { client: SeedDaemonClient; workspaceId: string; agentId: string };

/** Start real, cancellable background work whose caller is idle and awaits its completion. */
export async function startSidebarWait(agent: WaitingAgent): Promise<() => Promise<void>> {
  await agent.client.waitForFinish(agent.agentId, 20_000);
  await agent.client.clearWorkspaceAttention(agent.workspaceId);
  const mcp = new Client({ name: "sidebar-wait-fixture", version: "1" });
  let childId: string;
  try {
    const cli = process.env.PILSNER_E2E_BINARY;
    const home = process.env.E2E_PASEO_HOME;
    if (!cli || !home) throw new Error("Missing isolated host fixture paths");
    await mcp.connect(new StdioClientTransport({
      command: path.join(path.dirname(cli), "pilsner-mcp"),
      args: ["--home", home, "--cli", cli],
      env: { PILSNER_AGENT_ID: agent.agentId, PILSNER_WORKSPACE_ID: agent.workspaceId },
    }));
    const response = await mcp.callTool({
      name: "create_agent",
      arguments: {
        title: "Background sidebar fixture",
        provider: "mock/five-minute-stream",
        settings: { modeId: "load-test" },
        workspaceId: agent.workspaceId,
        initialPrompt: "Stay active until sidebar fixture cleanup.",
        background: true,
        notifyOnFinish: true,
      },
    });
    expect(response).not.toMatchObject({ isError: true });
    childId = z.object({ agentId: z.string() }).parse(response.structuredContent).agentId;
  } finally {
    await mcp.close();
  }
  return async () => {
    // Revoke the callback first so cancellation does not wake the lead during teardown.
    await agent.client.cancelAgent(agent.agentId);
    await agent.client.cancelAgent(childId);
    await agent.client.waitForFinish(childId, 20_000);
  };
}
