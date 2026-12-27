import { once } from "node:events";
import path from "node:path";
import { createServer } from "node:http";
import type { ServerResponse } from "node:http";
import { buildHostWorkspaceRoute, buildSettingsHostSectionRoute } from "@/utils/host-routes";
import { expect, metroTest as test } from "../support/fixtures";
import { closeModelPicker, openModelPicker } from "../support/helpers/agent-profiles";
import { expectComposerVisible } from "../support/helpers/composer";
import { startAcpVendorHost } from "../support/helpers/isolated-acp-vendor";
import { clickNewChat } from "../support/helpers/launcher";

const model = { modelId: "workspace-fixture-model", name: "Workspace fixture model" };

test("real Hoplite relay discovers a synthetic model only in the registered checkout", async ({ page }) => {
  test.setTimeout(120_000);
  if (process.env.PILSNER_OFFLINE !== "1") throw new Error("Use the offline launcher");
  const command = process.env.HOPLITE_TEST_BINARY;
  if (!command || !path.isAbsolute(command)) throw new Error("Set HOPLITE_TEST_BINARY to the vendor CLI");
  const requests: Array<{ method: string; cwd?: string }> = [];
  let expectedCwd: string | undefined;
  let events: ServerResponse | undefined;
  const endpoint = createServer(async (request, response) => {
    const url = new URL(request.url ?? "/", "http://localhost");
    if (url.pathname !== "/acp" || request.headers.authorization !== "Bearer fixture") {
      response.writeHead(401).end();
      return;
    }
    if (request.method === "GET") {
      response.writeHead(200, { "Content-Type": "text/event-stream", "Acp-Connection-Id": "fixture" });
      response.write(": fixture\n\n");
      events = response;
      return;
    }
    if (request.method === "DELETE") {
      response.writeHead(204).end();
      return;
    }
    if (request.method !== "POST") {
      response.writeHead(405).end();
      return;
    }
    try {
      let body = "";
      for await (const chunk of request) {
        body += chunk;
        if (body.length > 1024 * 1024) {
          response.writeHead(413).end();
          return;
        }
      }
      const frame = JSON.parse(body);
      requests.push({ method: frame.method, cwd: frame.params?.cwd });
      if (frame.id === undefined) {
        response.writeHead(202).end();
        return;
      }
      const send = (fields: object) => {
        const payload = JSON.stringify({ jsonrpc: "2.0", id: frame.id, ...fields });
        if (frame.method !== "initialize" && events && !events.destroyed) {
          response.writeHead(202).end();
          events.write(`data: ${payload}\n\n`);
        } else {
          response.writeHead(200, {
            "Content-Type": "application/json", "Acp-Connection-Id": "fixture",
          }).end(payload);
        }
      };
      switch (frame.method) {
        case "initialize":
          send({ result: { protocolVersion: 1, agentCapabilities: {}, authMethods: [] } });
          break;
        case "session/new":
          if (frame.params?.cwd !== expectedCwd) {
            send({ error: { code: -32602, message: "Synthetic fixture has no project for this directory" } });
          } else {
            send({ result: { sessionId: "fixture-session", models: {
              currentModelId: model.modelId, availableModels: [model],
            } } });
          }
          break;
        case "authenticate":
        case "session/close":
          send({ result: {} });
          break;
        default:
          send({ error: { code: -32601, message: "Unsupported fixture method" } });
      }
    } catch {
      response.writeHead(400).end();
    }
  });
  let fixture: Awaited<ReturnType<typeof startAcpVendorHost>> | undefined;
  try {
    endpoint.listen(0, "127.0.0.1");
    await once(endpoint, "listening");
    const address = endpoint.address();
    if (!address || typeof address === "string") throw new Error("Missing Hoplite fixture port");
    const host = await startAcpVendorHost("hoplite", {
      adapter: "hoplite", command, args: ["acp", "--project", "10000000-0000-4000-8000-000000000001"],
      label: "Hoplite", probe: true,
    }, {
      HOPLITE_ACP_URL: `http://localhost:${address.port}/acp`,
      HOPLITE_ACP_API_KEY: "fixture",
      NO_BROWSER: "true",
      NODE_ENV: "development",
    });
    fixture = host;
    expectedCwd = host.cwd;
    const globalEntry = async () => (await host.client.getProvidersSnapshot()).entries.find(
      (entry) => entry.provider === "hoplite",
    );
    expect(await globalEntry()).toMatchObject({ models: [] });
    expect(requests).toHaveLength(0);
    expect(await host.client.refreshProvidersSnapshot({ cwd: host.cwd, providers: ["hoplite"] }))
      .toMatchObject({ acknowledged: true });
    try {
      await expect.poll(async () => (await host.client.getProvidersSnapshot({ cwd: host.cwd })).entries.find(
        (row) => row.provider === "hoplite",
      ), { timeout: 10_000 }).toMatchObject({ status: "ready" });
    } catch (error) {
      console.log("Hoplite loopback traffic", requests, (await host.client.getProvidersSnapshot({ cwd: host.cwd })).entries.find((row) => row.provider === "hoplite"));
      throw error;
    }

    await host.seedBrowser(page);
    await page.goto(buildHostWorkspaceRoute(host.serverId, host.workspace.id));
    await clickNewChat(page);
    await expectComposerVisible(page);
    await openModelPicker(page);
    await expect(page.getByText(model.name, { exact: true }).last()).toBeVisible({ timeout: 30_000 });
    await page.screenshot({ path: test.info().outputPath("hoplite-local-relay-models.png") });
    await closeModelPicker(page);

    const local = await host.client.listProviderModels("hoplite", { cwd: host.cwd });
    expect(local.error).toBeNull();
    expect(local.models).toContainEqual(expect.objectContaining({ id: model.modelId, label: model.name }));
    expect(requests.filter((req) => req.method === "session/new")).toContainEqual({
      method: "session/new", cwd: host.cwd,
    });
    expect(requests.filter((req) => req.method === "session/new").every((req) => req.cwd === host.cwd)).toBe(true);

    const beforeGlobalRefresh = requests.length;
    await page.goto(buildSettingsHostSectionRoute(host.serverId, "providers"));
    await page.getByRole("button", { name: "Hoplite provider details", exact: true }).click();
    const refresh = page.getByRole("button", { name: "Refresh", exact: true });
    await refresh.click();
    await expect(refresh).toBeEnabled();
    expect(await globalEntry()).toMatchObject({ models: [] });
    expect(requests).toHaveLength(beforeGlobalRefresh);
  } finally {
    await fixture?.close();
    endpoint.closeAllConnections();
    await new Promise<void>((resolve) => endpoint.close(() => resolve()));
  }
});
