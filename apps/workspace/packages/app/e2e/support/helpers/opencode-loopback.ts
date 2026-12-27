import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { expect, type Page } from "@playwright/test";
import { connectDaemonClient } from "./daemon-client-loader";
import { buildHostWorkspaceRoute } from "../../../src/utils/host-routes";
import { buildSeededHost } from "./daemon-registry";
import { startLoopbackDaemonRoute } from "./loopback-daemon-route";
import { startIsolatedHostDaemon } from "./isolated-host-daemon";
import { buildAgentRoute } from "./mock-agent";
import type { SeedDaemonClient } from "./seed-client";
import { createTempGitRepo } from "./workspace";

export const reasoningModel = "fixture/reasoning";
export const plainModel = "fixture/plain";
export const rewindFilePrompt = "Create the fixture rewind file.";
export const rewindFileName = "qa.txt";
export const rewindFileContents = "Native fixture write.\n";
export const replyText = (model: string) => `Loopback reply from ${model}`;

export function startOpenCodeLoopback({ warmCatalog = true } = {}) {
  return startNativeLoopback("opencode", warmCatalog);
}

export function startPiLoopback() {
  return startNativeLoopback("pi", false);
}

async function startNativeLoopback(provider: "opencode" | "pi", warmCatalog: boolean) {
  if (process.env.PILSNER_OFFLINE !== "1") throw new Error("Run native fixtures in the offline launcher");
  const binaryEnv = provider === "opencode" ? "OPENCODE_TEST_BINARY" : "PI_TEST_BINARY";
  const command = process.env[binaryEnv];
  if (!command || !path.isAbsolute(command)) throw new Error(`Set ${binaryEnv} to an isolated vendor binary`);
  const root = await mkdtemp(path.join(tmpdir(), `browser-${provider}-`));
  const repo = await createTempGitRepo(`browser-${provider}-checkout-`);
  const requests: Array<{ model: string; reasoning: unknown; prompts: string[] }> = [];
  const backend = createServer(async (request, response) => {
    if (request.method !== "POST" || request.url !== "/v1/chat/completions") {
      response.writeHead(404).end();
      return;
    }
    try {
      let raw = "";
      for await (const chunk of request) {
        raw += chunk;
        if (raw.length > 1024 * 1024) {
          response.writeHead(413).end();
          return;
        }
      }
      const input = JSON.parse(raw);
      if (!["reasoning", "plain"].includes(input.model)) {
        response.writeHead(400).end();
        return;
      }
      const prompts = input.messages.filter((m: { role: string }) => m.role === "user")
        .map((m: { content: unknown }) => typeof m.content === "string" ? m.content : JSON.stringify(m.content));
      requests.push({ model: input.model, reasoning: input.reasoning_effort, prompts });
      const shouldWrite = input.stream && input.messages.at(-1)?.role === "user"
        && prompts.at(-1)?.includes(rewindFilePrompt)
        && input.tools?.some((tool: { function?: { name?: string } }) => tool.function?.name === "write");
      const taskStage = prompts.at(-1)?.includes("OPENCODE_FIXTURE_TASKS")
        ? input.messages.filter((m: { role: string; tool_call_id?: string }) =>
            m.role === "tool" && m.tool_call_id?.startsWith("fixture_todos_")).length
        : undefined;
      const statuses = [
        ["pending", "pending"], ["in_progress", "pending"],
        ["completed", "in_progress"], ["completed", "completed"],
      ];
      const answer = taskStage === undefined ? replyText(input.model) : "TASKS_COMPLETE";
      const packet = { id: "chatcmpl-fixture", model: input.model, created: 0 };
      if (input.stream) {
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        const chunk = (delta: object, finish_reason: string | null) => response.write(
          `data: ${JSON.stringify({
            ...packet, object: "chat.completion.chunk",
            choices: [{ index: 0, delta, finish_reason }],
          })}\n\n`,
        );
        if (provider === "opencode" && taskStage !== undefined && taskStage < statuses.length) {
          const todo = input.tools?.find((tool: { function?: { name?: string } }) =>
            tool.function?.name?.toLowerCase() === "todowrite");
          if (!todo?.function?.name) throw new Error("Native OpenCode TodoWrite unavailable");
          chunk({ role: "assistant", tool_calls: [{
            index: 0, id: `fixture_todos_${taskStage}`, type: "function", function: {
              name: todo.function.name, arguments: JSON.stringify({ todos: statuses[taskStage].map((status, index) => ({
                content: `OpenCode inventory ${index === 0 ? "alpha" : "beta"}`, status, priority: "medium", id: String(index + 1),
              })) }),
            },
          }] }, null);
          chunk({}, "tool_calls");
        } else if (shouldWrite) {
          chunk({ role: "assistant", tool_calls: [{
            index: 0, id: "fixture_write", type: "function", function: {
              name: "write", arguments: JSON.stringify({
                [provider === "opencode" ? "filePath" : "path"]: path.join(repo.path, rewindFileName),
                content: rewindFileContents,
              }),
            },
          }] }, null);
          chunk({}, "tool_calls");
        } else {
          chunk({ role: "assistant", content: answer }, null);
          chunk({}, "stop");
        }
        response.end("data: [DONE]\n\n");
      } else {
        response.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({
          ...packet, object: "chat.completion",
          choices: [{ index: 0, message: { role: "assistant", content: answer }, finish_reason: "stop" }],
          usage: { prompt_tokens: 7, completion_tokens: 4, total_tokens: 11 },
        }));
      }
    } catch {
      response.writeHead(400).end();
    }
  });
  await new Promise<void>((resolve, reject) => {
    backend.once("error", reject);
    backend.listen(0, "127.0.0.1", resolve);
  });
  const address = backend.address();
  if (!address || typeof address === "string") throw new Error("Missing loopback model port");
  const environment = {
    NODE_ENV: "development" as const,
    XDG_CONFIG_HOME: path.join(root, "config"),
    XDG_CACHE_HOME: path.join(root, "cache"),
    XDG_STATE_HOME: path.join(root, "state"),
    XDG_DATA_HOME: path.join(root, "data"),
    OPENCODE_DISABLE_AUTOUPDATE: "true",
    OPENCODE_DISABLE_DEFAULT_PLUGINS: "true",
    OPENCODE_DISABLE_MODELS_FETCH: "true",
    OPENCODE_CONFIG_CONTENT: JSON.stringify({
      model: reasoningModel,
      small_model: plainModel,
      enabled_providers: ["fixture"],
      provider: {
        fixture: {
          npm: "@ai-sdk/openai-compatible",
          options: { baseURL: `http://127.0.0.1:${address.port}/v1`, apiKey: "fixture" },
          models: {
            reasoning: { name: "Reasoning fixture", limit: { context: 32000, output: 4096 }, variants: { medium: { reasoningEffort: "medium" } } },
            plain: { name: "Plain fixture", limit: { context: 32000, output: 4096 } },
          },
        },
      },
    }),
  };
  const piDir = path.join(root, "pi-agent");
  const nativeEnvironment = provider === "opencode" ? environment : {
    NODE_ENV: "development" as const,
    PI_OFFLINE: "1",
    PI_TELEMETRY: "0",
    PI_CODING_AGENT_DIR: piDir,
  };
  const runVendor = (...args: string[]) => {
    const childRun = promisify(execFile)(command, args, {
      cwd: repo.path, timeout: 30_000, env: { ...process.env, ...nativeEnvironment, PWD: repo.path },
    });
    childRun.child.stdin?.end();
    return childRun;
  };
  let route: Awaited<ReturnType<typeof startLoopbackDaemonRoute>> | undefined;
  let daemon: Awaited<ReturnType<typeof startIsolatedHostDaemon>> | undefined;
  let client: Pick<SeedDaemonClient, "close"> | undefined;
  const close = async () => {
    try {
      await route?.close();
      await client?.close();
      await daemon?.close();
    } finally {
      backend.closeAllConnections();
      await new Promise<void>((resolve) => backend.close(() => resolve()));
      await Promise.all([repo.cleanup(), rm(root, { recursive: true, force: true })]);
    }
  };
  try {
    if (provider === "opencode") {
      expect((await runVendor("models", "--verbose")).stdout).toContain(reasoningModel);
    } else {
      await mkdir(piDir);
      await writeFile(path.join(piDir, "models.json"), JSON.stringify({
        providers: {
          fixture: {
            baseUrl: `http://127.0.0.1:${address.port}/v1`,
            api: "openai-completions",
            apiKey: "fixture",
            models: [{ id: "plain", name: "Plain fixture", contextWindow: 32000, maxTokens: 4096 }],
          },
        },
      }), { mode: 0o600 });
      const version = await runVendor("--version");
      expect(`${version.stdout}\n${version.stderr}`).toMatch(/^\d+\.\d+\.\d+$/m);
    }
    const password = randomUUID();
    const hostDaemon = await startIsolatedHostDaemon(`${provider}-loopback`, {
      password, environment: nativeEnvironment,
      config: {
        providers: {
          ...Object.fromEntries(
            ["claude", "codex", "copilot", "opencode", "pi", "omp"]
              .filter((id) => id !== provider).map((id) => [id, { disabled: true }]),
          ),
          [provider]: provider === "opencode"
            ? { command, defaultModel: reasoningModel, defaultModeId: "build", probe: true, env: environment }
            : { command, defaultModel: plainModel, env: nativeEnvironment,
                args: ["--offline", "--no-extensions", "--no-skills", "--no-prompt-templates", "--no-themes"],
                models: [{ id: plainModel, label: "Plain fixture", isDefault: true }] },
        },
      },
    });
    daemon = hostDaemon;
    type NativeClient = Omit<SeedDaemonClient, "fetchAgent"> & {
      fetchAgent(options: { agentId: string }): Promise<{ agent: {
        model: string | null;
        thinkingOptionId: string | null;
      } } | null>;
    };
    const seed = await connectDaemonClient<NativeClient>({
      port: daemon.port, clientIdPrefix: `${provider}-loopback`,
    });
    client = seed;
    const result = await seed.createWorkspace({ source: { kind: "directory", path: repo.path } });
    const workspace = result.workspace;
    if (!workspace) throw new Error(result.error ?? "No native provider workspace");
    if (warmCatalog) {
      const hostBinary = process.env.PILSNER_E2E_BINARY!;
      await expect.poll(async () => {
        const catalog = await promisify(execFile)(hostBinary, [
          "--home", hostDaemon.paseoHome, "--json", "provider", "refresh",
          "--workspace", workspace.id, "opencode",
        ], { timeout: 25_000 });
        return JSON.parse(catalog.stdout).providers.find((item: { provider: string }) => item.provider === "opencode");
      }, { timeout: 45_000 }).toMatchObject({
        status: "ready",
        models: expect.arrayContaining([
          expect.objectContaining({
            id: reasoningModel,
            thinkingOptions: expect.arrayContaining([expect.objectContaining({ id: "medium" })]),
          }),
          expect.objectContaining({ id: plainModel }),
        ]),
      });
    }
    const browserRoute = await startLoopbackDaemonRoute(
      hostDaemon.port, `http://localhost:${process.env.E2E_METRO_PORT}`,
    );
    route = browserRoute;
    async function seedBrowser(page: Page) {
      const host = buildSeededHost({
        serverId: hostDaemon.serverId, endpoint: browserRoute.endpoint,
        nowIso: new Date().toISOString(),
      });
      await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
      await page.addInitScript((record) => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([record]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, host);
    }
    return {
      requests,
      cwd: repo.path,
      workspace,
      client: seed,
      serverId: daemon.serverId,
      async cli(...args: string[]) {
        const binary = process.env.PILSNER_E2E_BINARY;
        if (!binary || !path.isAbsolute(binary)) throw new Error("Expected an isolated Rust host");
        const result = await promisify(execFile)(
          binary, ["--home", hostDaemon.paseoHome, "--json", ...args],
          { cwd: repo.path, timeout: 45_000 },
        );
        return JSON.parse(result.stdout);
      },
      close,
      async openWorkspace(page: Page) {
        await seedBrowser(page);
        await page.goto(buildHostWorkspaceRoute(hostDaemon.serverId, workspace.id));
      },
      async openAgent(page: Page, agentId: string) {
        await seedBrowser(page);
        await page.goto(buildAgentRoute(workspace.id, agentId, hostDaemon.serverId));
        await expect(page.getByTestId(`workspace-tab-agent_${agentId}`)).toBeVisible({ timeout: 30_000 });
      },
      run: runVendor,
    };
  } catch (error) {
    await close();
    throw error;
  }
}
