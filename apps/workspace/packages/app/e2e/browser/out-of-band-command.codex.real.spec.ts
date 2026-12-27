import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { expect, metroTest as test } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import { startAcpVendorHost } from "../support/helpers/isolated-acp-vendor";

test("real Codex settles a native goal clear without starting a turn", async ({ page }) => {
  test.setTimeout(90_000);
  const codex = process.env.CODEX_TEST_BINARY;
  const pilsner = process.env.PILSNER_E2E_BINARY;
  if (process.env.PILSNER_OFFLINE !== "1" || !codex || !path.isAbsolute(codex) || !pilsner) {
    throw new Error("Run with the isolated vendor and host binaries in the offline launcher");
  }
  const root = await mkdtemp(path.join(tmpdir(), "pilsner-codex-goal-"));
  const scripts = path.resolve(__dirname, "../../../../../../tests");
  const backend = spawn("python3", ["-B", path.join(scripts, "codex_loopback_model.py"), root],
    { stdio: ["ignore", "pipe", "inherit"] });
  let fixture: Awaited<ReturnType<typeof startAcpVendorHost>> | undefined;
  try {
    const lines = createInterface({ input: backend.stdout });
    const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
    expect(port).toMatch(/^\d+$/);
    const provider = JSON.parse(execFileSync("python3", [
      "-B", path.join(scripts, "codex_loopback_journey.py"), "--config", codex, root, `http://127.0.0.1:${port}`,
    ], { encoding: "utf8", timeout: 10_000 }));
    const host = await startAcpVendorHost("codex", provider, provider.env);
    fixture = host;
    const agent = await host.client.createAgent({
      provider: "codex", model: "fixture-model", workspaceId: host.workspace.id, cwd: host.cwd, title: "Codex goal",
    });
    await host.openAgent(page, agent.id);
    await submitMessageWithButton(page, "Reply with exactly CODEX_FIXTURE_INITIAL.");
    await expect(page.getByTestId("assistant-message").last()).toContainText("CODEX_FIXTURE_INITIAL", { timeout: 30_000 });
    expect((await host.client.waitForFinish(agent.id, 20_000)).status).toBe("idle");
    const native = JSON.parse(execFileSync(pilsner, ["--home", host.home, "--json", "rpc", "agent.get",
      JSON.stringify({ id: agent.id })], { encoding: "utf8", timeout: 10_000 }));
    expect(native.sessionId).toBeTruthy();
    const scope = { codex, cwd: host.cwd, environment: provider.env, threadId: native.sessionId };
    await nativeGoal(scope, "set");
    expect((await nativeGoal(scope, "get")).goal.objective).toBe("Disposable fixture goal");

    const journal = path.join(root, "requests.jsonl");
    const before = await readFile(journal, "utf8");
    await submitMessageWithButton(page, "/goal clear");
    const row = page.getByTestId("user-message").filter({ hasText: "/goal clear" });
    await expect(row).toBeVisible();
    await expect(row).toHaveAttribute("aria-busy", "false", { timeout: 20_000 });
    await expect(page.getByTestId("assistant-message").last()).toContainText("Codex goal cleared.");
    await expect(page.getByTestId("turn-working-indicator")).toHaveCount(0);
    expect((await nativeGoal(scope, "get")).goal).toBeNull();
    expect(await readFile(journal, "utf8")).toBe(before);
  } finally {
    await fixture?.close();
    backend.kill();
    await rm(root, { recursive: true, force: true });
  }
});

async function nativeGoal(scope: { codex: string; cwd: string; environment: NodeJS.ProcessEnv; threadId: string }, method: "set" | "get") {
  const child = spawn(scope.codex, ["app-server"], {
    cwd: scope.cwd, env: { ...process.env, ...scope.environment }, stdio: ["pipe", "pipe", "ignore"],
  });
  const lines = createInterface({ input: child.stdout });
  const timer = setTimeout(() => child.kill(), 10_000);
  const send = (frame: object) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...frame }) + "\n");
  try {
    send({ id: 1, method: "initialize", params: {
      clientInfo: { name: "fixture", version: "1" }, capabilities: { experimentalApi: true },
    } });
    for await (const line of lines) {
      const frame = JSON.parse(line);
      if (frame.id === 1) {
        if (frame.error) throw new Error("Codex fixture initialization failed");
        send({ method: "initialized", params: {} });
        send({ id: 2, method: `thread/goal/${method}`, params: {
          threadId: scope.threadId, ...(method === "set" ? { objective: "Disposable fixture goal", origin: "user" } : {}),
        } });
      } else if (frame.id === 2) {
        if (frame.error || !frame.result) throw new Error("Codex fixture goal request failed");
        return frame.result;
      }
    }
    throw new Error("Codex fixture goal request timed out");
  } finally {
    clearTimeout(timer);
    lines.close();
    child.stdin.end();
    child.kill();
  }
}
