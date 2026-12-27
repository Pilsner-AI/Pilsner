import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { test, expect } from "../support/fixtures";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { gotoWorkspace } from "../support/helpers/launcher";
import {
  chooseModel,
  reselectModel,
  startWithoutRememberedModel,
  expectCreatedModelAgents,
  expectRememberedModel,
  expectSavedSelection,
} from "../support/helpers/model-memory";
import {
  openGlobalNewWorkspaceComposer,
  submitNewWorkspacePrompt,
} from "../support/helpers/new-workspace";
import { seedWorkspace } from "../support/helpers/seed-client";
import { waitForSidebarHydration } from "../support/helpers/workspace-ui";
import { replaceSyntheticProvider, useSyntheticProviderHost } from "../support/helpers/synthetic-provider-host";

useSyntheticProviderHost();

test("remembers real Codex GPT-6 Astra after repeated successful workspace creation", async ({
  page,
}) => {
  test.setTimeout(180_000);
  const binary = process.env.CODEX_TEST_BINARY;
  if (!binary || !path.isAbsolute(binary) || process.env.PILSNER_OFFLINE !== "1" || !process.env.PILSNER_E2E_BINARY) {
    throw new Error("Run with CODEX_TEST_BINARY in the offline Rust host launcher");
  }
  const workspace = await seedWorkspace({ repoPrefix: "codex-astra-memory-", cleanupProjectWorkspaces: true });
  const client = await connectDaemonClient<DaemonClient>({ clientIdPrefix: "codex-astra-memory" });
  const root = await mkdtemp(path.join(tmpdir(), "pilsner-astra-"));
  const model = spawn("python3", ["-B", path.resolve("../../../../tests/codex_loopback_model.py"), root], {
    stdio: ["ignore", "pipe", "inherit"],
  });
  try {
    const lines = createInterface({ input: model.stdout });
    const [port] = await once(lines, "line", { signal: AbortSignal.timeout(10_000) }).finally(() => lines.close());
    expect(port).toMatch(/^[1-9][0-9]{0,4}$/);
    await writeFile(path.join(root, "config.toml"), [
      'model_provider = "fixture"',
      'check_for_update_on_startup = false',
      '[model_providers.fixture]',
      'name = "Loopback fixture"',
      `base_url = "http://127.0.0.1:${port}/v1"`,
      'wire_api = "responses"',
      'requires_openai_auth = false',
    ].join("\n"));
    await replaceSyntheticProvider(client, "codex", { command: binary, probe: true, env: { CODEX_HOME: root } });
    await client.refreshProvidersSnapshot({ cwd: workspace.repoPath, providers: ["codex"] });
    await expect
      .poll(
        async () =>
          (await client.getProvidersSnapshot({ cwd: workspace.repoPath })).entries.find(
            (entry) => entry.provider === "codex",
          )?.status,
        { timeout: 60_000 },
      )
      .toBe("ready");
    const snapshot = await client.getProvidersSnapshot({ cwd: workspace.repoPath });
    const codex = snapshot.entries.find((entry) => entry.provider === "codex");
    expect(codex?.status).toBe("ready");
    const astra = codex?.models?.find((model) => model.id === "gpt-6-astra");
    expect(astra?.id).toBe("gpt-6-astra");
    const label = astra!.label;
    await startWithoutRememberedModel(page);
    await gotoWorkspace(page, workspace.workspaceId);
    await waitForSidebarHydration(page);
    await openGlobalNewWorkspaceComposer(page);
    for (const [index, select] of [chooseModel, reselectModel].entries()) {
      const count = index + 1;
      await test.step(`create workspace ${count} and return`, async () => {
        await select(page, "codex", label);
        await expectSavedSelection(page, "codex", "gpt-6-astra");
        const marker = index === 0 ? "CODEX_FIXTURE_FIRST" : "CODEX_FIXTURE_SECOND";
        await submitNewWorkspacePrompt(page, `Reply with ${marker}. Do not use tools or change files.`);
        await expect(page).toHaveURL(/\/workspace\//);
        await expectCreatedModelAgents(page, client, "codex", "gpt-6-astra", count);
        await expect(
          page.getByTestId("assistant-message").filter({ hasText: marker, visible: true }),
        ).toBeVisible({
          timeout: 60_000,
        });
        // The final text can render before Codex closes the native turn.
        const { entries } = await workspace.client.fetchAgents({ scope: "active" });
        for (const { agent } of entries) {
          if (agent.provider !== "codex") continue;
          const result = await workspace.client.waitForFinish(agent.id, 30_000);
          expect(result.status).toBe("idle");
          expect(result.final?.lastError).toBeFalsy();
        }
        await openGlobalNewWorkspaceComposer(page);
        await expectSavedSelection(page, "codex", "gpt-6-astra");
        await expectRememberedModel(page, label);
      });
    }
    const requests = (await readFile(path.join(root, "requests.jsonl"), "utf8")).trim().split("\n");
    expect(requests.map((row) => JSON.parse(row).model)).toEqual(["gpt-6-astra", "gpt-6-astra"]);
    await page.screenshot({ path: test.info().outputPath("astra-remembered.png") });
  } finally {
    try {
      await workspace.cleanup();
      await replaceSyntheticProvider(client, "codex", { disabled: true });
    } finally {
      model.kill();
      await client.close();
      await rm(root, { recursive: true, force: true });
    }
  }
});
