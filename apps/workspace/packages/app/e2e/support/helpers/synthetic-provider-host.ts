import { randomUUID } from "node:crypto";
import { readFile, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { test } from "../fixtures";
import { getE2EDaemonPort } from "./daemon-port";
import { rustHostTicket } from "./rust-host";
import { rustMockProvider } from "./isolated-host-daemon";

export function syntheticProviderHostConfig(overrides: Record<string, unknown> = {}) {
  return {
    providers: {
      mock: rustMockProvider,
      claude: {
        label: "Claude",
        command: "/bin/false",
        probe: false,
        models: [{ id: "fixture-claude", label: "Fixture Claude", isDefault: true }],
      },
      codex: { disabled: true },
      copilot: { disabled: true },
      opencode: { disabled: true },
      pi: { disabled: true },
      omp: { disabled: true },
      ...overrides,
    },
  };
}

// Browser fixtures must never discover or diagnose a developer's installed CLI.
export function useSyntheticProviderHost(): void {
  if (!process.env.PILSNER_E2E_BINARY) return;
  test.use({ e2eDaemonConfig: syntheticProviderHostConfig() });
}

// The guarded worker owns this config. The graphical Settings API does not
// accept arbitrary executable provider recipes.
export async function replaceSyntheticProvider(
  client: { reloadDaemonConfig(): Promise<{ appliedPaths: string[]; error?: string | null }> },
  id: string,
  profile?: Record<string, unknown>,
): Promise<void> {
  const home = process.env.E2E_PASEO_HOME;
  if (!process.env.PILSNER_E2E_BINARY || !home || !rustHostTicket(Number(getE2EDaemonPort()))) {
    throw new Error("Missing registered synthetic provider host");
  }
  const configPath = path.join(home, "config.json");
  const original = await readFile(configPath, "utf8");
  const config = JSON.parse(original) as { providers?: Record<string, unknown> };
  const current = config.providers?.[id];
  if (JSON.stringify(current) === JSON.stringify(profile)) return;
  const profiles = (config.providers ??= {});
  if (profile) profiles[id] = profile;
  else delete profiles[id];
  const temporary = path.join(home, `provider-fixture-${randomUUID()}.json`);
  const replace = async (data: string) => {
    try {
      await writeFile(temporary, data, { mode: 0o600, flag: "wx" });
      await rename(temporary, configPath);
    } finally {
      await rm(temporary, { force: true });
    }
  };
  await replace(JSON.stringify(config));
  try {
    const report = await client.reloadDaemonConfig();
    if (report.error || !report.appliedPaths.includes("providers")) {
      throw new Error(report.error ?? "Synthetic provider config was not applied");
    }
  } catch (error) {
    try {
      await replace(original);
      await client.reloadDaemonConfig();
    } catch (restoreError) {
      throw new AggregateError([error, restoreError], "Could not reload or restore provider fixture");
    }
    throw error;
  }
}
