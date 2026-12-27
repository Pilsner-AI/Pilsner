import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { appendFile, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { startAcpVendorHost } from "./isolated-acp-vendor";

export async function startCodexLoopback(
  config: Record<string, unknown> = {},
  probe = false,
  approvedTools: readonly string[] = [],
) {
  const codex = process.env.CODEX_TEST_BINARY;
  const pilsner = process.env.PILSNER_E2E_BINARY;
  if (process.env.PILSNER_OFFLINE !== "1" || !codex || !path.isAbsolute(codex) || !pilsner) {
    throw new Error("Run with the isolated vendor and host binaries in the offline launcher");
  }
  const root = await mkdtemp(path.join(tmpdir(), "pilsner-codex-loopback-"));
  const scripts = path.resolve(__dirname, "../../../../../../../tests");
  const backend = spawn("python3", ["-B", path.join(scripts, "codex_loopback_model.py"), root], {
    stdio: ["ignore", "pipe", "inherit"],
  });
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
    const provider = JSON.parse(execFileSync("python3", [
      "-B", path.join(scripts, "codex_loopback_journey.py"), "--config", codex, root, `http://127.0.0.1:${port}`,
    ], { encoding: "utf8", timeout: 10_000 }));
    if (probe) provider.probe = true;
    if (approvedTools.length) {
      if (!approvedTools.every((name) => /^[a-z_]+$/.test(name))) {
        throw new Error("Invalid Codex fixture tool approval");
      }
      // Scoped owner approvals in the disposable Codex profile. A missing
      // host injection leaves only this inert placeholder transport.
      const approvals = approvedTools.map((name) =>
        `[mcp_servers.pilsner.tools.${name}]\napproval_mode = "approve"\n`,
      );
      await appendFile(path.join(provider.env.CODEX_HOME, "config.toml"), [
        '\n[mcp_servers.pilsner]\ncommand = "/bin/false"\n', ...approvals,
      ].join("\n"));
    }
    const active = await startAcpVendorHost("codex", provider, provider.env, config);
    host = active;
    return {
      root, codex, provider, host: active, close,
      rpc(method: string, args: Record<string, unknown>) {
        return JSON.parse(execFileSync(pilsner, ["--home", active.home, "--json", "rpc", method,
          JSON.stringify(args)], { encoding: "utf8", timeout: 10_000, stdio: ["ignore", "pipe", "pipe"] }));
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}
