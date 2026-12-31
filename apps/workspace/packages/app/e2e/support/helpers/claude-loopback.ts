import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { startAcpVendorHost } from "./isolated-acp-vendor";

export async function startClaudeLoopback() {
  const command = process.env.CLAUDE_TEST_BINARY;
  if (process.env.PILSNER_OFFLINE !== "1" || !command || !path.isAbsolute(command)) {
    throw new Error("Run with the disposable Claude binary in the offline launcher");
  }
  const root = await mkdtemp(path.join(tmpdir(), "browser-claude-model-"));
  const script = path.resolve(__dirname, "../../../../../../../tests/claude_loopback_model.py");
  const backend = spawn("python3", ["-B", script, root], { stdio: ["ignore", "pipe", "inherit"] });
  let host: Awaited<ReturnType<typeof startAcpVendorHost>> | undefined;
  async function close() {
    try {
      await host?.close();
    } finally {
      backend.kill();
      await rm(root, { recursive: true, force: true });
    }
  }
  try {
    const lines = createInterface({ input: backend.stdout });
    const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
    if (!/^\d+$/.test(port)) throw new Error("Missing loopback model port");
    const config = path.join(root, "config");
    await mkdir(config, { mode: 0o700 });
    // Claude normally auto-allows low-risk commands. Require a decision for
    // these specific fixture tools without affecting any other profile.
    await writeFile(path.join(config, "settings.json"), JSON.stringify({
      permissions: { ask: ["Bash(sleep 20)", "Bash(sleep 120)", "Bash(sleep 180)", "Bash(sleep 181)", "Monitor"] },
    }), { mode: 0o600 });
    const env = {
      CLAUDE_CONFIG_DIR: config, ANTHROPIC_BASE_URL: `http://127.0.0.1:${port}`,
      ANTHROPIC_API_KEY: "fixture-only", DISABLE_TELEMETRY: "1",
      CLAUDE_CODE_OAUTH_TOKEN: "fixture-only",
      DISABLE_NON_ESSENTIAL_MODEL_CALLS: "1", ENABLE_TOOL_SEARCH: "false",
      NODE_ENV: "development" as const,
      CLAUDE_CODE_ENABLE_TASKS: "true", CLAUDE_CODE_ENABLE_TODO_TOOLS: "true", CLAUDE_CODE_TASK_LIST_ID: "pilsner-fixture",
    };
    host = await startAcpVendorHost("claude", {
      command, probe: false, defaultModel: "haiku", defaultModeId: "default",
      models: [{ id: "haiku", isDefault: true }, { id: "opus" }],
      modes: [
        { id: "default", label: "Default", args: ["--permission-mode", "default"] },
        { id: "plan", label: "Plan", args: ["--permission-mode", "plan"] },
      ],
    }, env);
    return { ...host, root, close };
  } catch (error) {
    await close();
    throw error;
  }
}
