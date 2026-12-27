import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { createInterface } from "node:readline";
import { expect, metroTest as test } from "../support/fixtures";
import { submitMessageWithButton } from "../support/helpers/composer";
import { startCodexLoopback } from "../support/helpers/codex-loopback";

test("real Codex settles a native goal clear without starting a turn", async ({ page }) => {
  test.setTimeout(90_000);
  const fixture = await startCodexLoopback();
  try {
    const { host, codex, root, provider, rpc } = fixture;
    const agent = await host.client.createAgent({
      provider: "codex", model: "fixture-model", workspaceId: host.workspace.id, cwd: host.cwd, title: "Codex goal",
    });
    await host.openAgent(page, agent.id);
    await submitMessageWithButton(page, "Reply with exactly CODEX_FIXTURE_INITIAL.");
    await expect(page.getByTestId("assistant-message").last()).toContainText("CODEX_FIXTURE_INITIAL", { timeout: 30_000 });
    expect((await host.client.waitForFinish(agent.id, 20_000)).status).toBe("idle");
    const native = rpc("agent.get", { id: agent.id });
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
    await fixture.close();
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
