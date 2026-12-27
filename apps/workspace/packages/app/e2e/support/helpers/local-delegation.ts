import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { expect, type Page } from "@playwright/test";
import { connectDaemonClient } from "./daemon-client-loader";
import { buildSeededHost } from "./daemon-registry";
import { startIsolatedHostDaemon } from "./isolated-host-daemon";
import { buildAgentRoute } from "./mock-agent";
import type { SeedDaemonClient } from "./seed-client";
import { createTempGitRepo } from "./workspace";

type Target = NonNullable<Awaited<ReturnType<SeedDaemonClient["createWorkspace"]>>["workspace"]>;
type Outcome =
  | { isError: true }
  | { isError?: false; structuredContent: { agentId: string; workspaceId: string; parentAgentId: string } };

export const DELEGATION_MODEL_LABEL = "Delegation fixture";

/** A disposable Rust host and synthetic Codex turn that invokes the bundled MCP server. */
export async function seedLocalDelegation() {
  const binary = process.env.PILSNER_E2E_BINARY;
  if (!binary) throw new Error("Local delegation fixture requires the Rust host");
  const root = await mkdtemp(path.join(tmpdir(), "browser-local-delegation-"));
  const password = randomUUID();
  const python = "/usr/bin/python3";
  const provider = path.resolve(__dirname, "../../../../../../../tests/mcp_delegation_journey.py");
  const daemon = await startIsolatedHostDaemon("browser-local-delegation", {
    password,
    config: {
      tools: { enabled: true },
      providers: {
        codex: {
          command: python,
          probe: false,
          args: ["-B", provider, "--provider", root],
          models: [{ id: "fixture", label: DELEGATION_MODEL_LABEL }],
        },
        ...Object.fromEntries(
          ["claude", "copilot", "opencode", "pi", "omp"].map((name) => [name, { disabled: true }]),
        ),
      },
    },
  });
  const repos: Array<Awaited<ReturnType<typeof createTempGitRepo>>> = [];
  const client = await connectDaemonClient<SeedDaemonClient>({
    clientIdPrefix: "browser-local-delegation",
    port: daemon.port,
  });
  const close = async () => {
    try {
      await client.close();
      await daemon.close();
    } finally {
      await Promise.all(repos.map((repo) => repo.cleanup()));
      await rm(root, { recursive: true, force: true });
    }
  };
  const createWorkspace = async (title: string, project?: Target): Promise<Target> => {
    let cwd = project?.workspaceDirectory;
    if (!cwd) {
      const repo = await createTempGitRepo("browser-local-delegation-");
      repos.push(repo);
      cwd = repo.path;
    }
    const result = await client.createWorkspace({
      source: { kind: "directory", path: cwd, projectId: project?.projectId },
      title,
    });
    if (!result.workspace) throw new Error(result.error ?? "No delegation workspace");
    return result.workspace;
  };
  try {
    const source = await createWorkspace("Lead workspace");
    const parent = await client.createAgent({
      cwd: source.workspaceDirectory,
      workspaceId: source.id,
      title: "Delegating lead",
      provider: "codex",
      model: "fixture",
    });
    return {
      client,
      source,
      parent,
      serverId: daemon.serverId,
      port: daemon.port,
      createWorkspace,
      close,
      async grant(targets: Target[], additionallyTrusted: Target[] = []) {
        const configPath = path.join(daemon.paseoHome, "config.json");
        const config = JSON.parse(await readFile(configPath, "utf8"));
        config.trustedWorkspaces = [source.id, ...targets.map((target) => target.id),
          ...additionallyTrusted.map((target) => target.id)];
        config.childDelegations = targets.map((target) => ({
          parentAgentId: parent.id,
          sourceWorkspaceId: source.id,
          targetWorkspaceId: target.id,
        }));
        const pendingConfig = `${configPath}.fixture`;
        await writeFile(pendingConfig, JSON.stringify(config), { mode: 0o600 });
        await rename(pendingConfig, configPath);
        await promisify(execFile)(binary, [
          "--home", daemon.paseoHome, "--json", "rpc", "reload", '{"details":true}',
        ], { timeout: 25_000 });
      },
      async openParent(page: Page) {
        await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
        await page.route("**/*", (route) => route.fulfill({
          status: 200, contentType: "text/html", body: "<!doctype html>",
        }), { times: 1 });
        await page.goto("/");
        const host = buildSeededHost({
          serverId: daemon.serverId, endpoint: `127.0.0.1:${daemon.port}`,
          label: "Delegation host", nowIso: new Date().toISOString(),
        });
        await page.evaluate((seed) => {
          localStorage.setItem("@pilsner:e2e", "1");
          localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([seed]));
        }, { ...host, password });
        await page.goto(buildAgentRoute(source.id, parent.id, daemon.serverId));
        await page.waitForURL((url) => !url.searchParams.has("open"), { timeout: 30_000 });
      },
      async delegate(targets: Record<string, Target>, childPrompt: string) {
        await client.sendAgentMessage(parent.id, `delegate ${JSON.stringify({
          targets: Object.fromEntries(Object.entries(targets).map(([name, target]) => [name, target.id])),
          childPrompt,
        })}`);
        const outcomes = new Map<string, Outcome>();
        for (const name of Object.keys(targets)) {
          await expect.poll(async () => {
            try {
              const outcome = JSON.parse(await readFile(path.join(root, `${name}.json`), "utf8")) as Outcome;
              outcomes.set(name, outcome);
              return true;
            } catch (error) {
              if ((error as NodeJS.ErrnoException).code !== "ENOENT" && !(error instanceof SyntaxError)) throw error;
              return false;
            }
          }, { timeout: 35_000, message: `Wait for bundled MCP result for ${name}` }).toBe(true);
        }
        return outcomes;
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
