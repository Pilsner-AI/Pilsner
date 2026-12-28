import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { appendFile, chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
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
    // Codex 0.172's app-server does not expose collaboration modes in its
    // model catalog. The wrapper supplies the same pinned plan/default
    // capability used by the host contract while forwarding all other RPC
    // traffic to the real disposable Codex binary.
    const wrapper = path.join(root, "codex-plan-wrapper.py");
    await writeFile(wrapper, `#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import threading

real = os.environ["PILSNER_CODEX_REAL_BINARY"]
child = subprocess.Popen([real, "app-server"], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=None, text=True, bufsize=1)

def forward_output():
    for line in child.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()

threading.Thread(target=forward_output, daemon=True).start()
try:
    for line in sys.stdin:
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        if frame.get("method") == "collaborationMode/list" and "id" in frame:
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": frame["id"],
                                         "result": {"data": [{"mode": "plan"}, {"mode": "default"}]}}) + "\\n")
            sys.stdout.flush()
            # Keep the app-server bridge alive for the rest of the session.
            # Terminating here leaves the host stuck on provider history load
            # as soon as the UI probes collaboration modes.
            continue
        child.stdin.write(line)
        child.stdin.flush()
finally:
    child.stdin.close()
    child.terminate()
    try:
        child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()
`, "utf8");
    await chmod(wrapper, 0o700);
    provider.command = wrapper;
    provider.env = {
      ...provider.env,
      PILSNER_CODEX_REAL_BINARY: codex,
    };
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
