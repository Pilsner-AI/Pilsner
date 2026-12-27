import {
  closeModelPicker,
  openModelPicker,
  seedAgentProfiles,
} from "../support/helpers/agent-profiles";
import { expectComposerVisible } from "../support/helpers/composer";
import { clickNewChat, gotoWorkspace } from "../support/helpers/launcher";
import { seedWorkspace } from "../support/helpers/seed-client";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, metroTest, test } from "../support/fixtures";
import { gotoAppShell, openSettings } from "../support/helpers/app";
import { connectDaemonClient } from "../support/helpers/daemon-client-loader";
import { getServerId } from "../support/helpers/server-id";
import { buildSeededHost } from "../support/helpers/daemon-registry";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { useSyntheticProviderHost } from "../support/helpers/synthetic-provider-host";
import { buildSettingsHostSectionRoute } from "@/utils/host-routes";

import {
  expectProviderInstalledInSettings,
  findAcpCatalogProvider,
  installAcpCatalogProvider,
  openAddProvider,
  openProviderDetail,
  openSettingsHost,
  openSettingsHostSection,
} from "../support/helpers/settings";

useSyntheticProviderHost();

const rust = Boolean(process.env.PILSNER_E2E_BINARY);
const ACP_PROVIDER = rust ? { id: "junie", name: "Junie" } : { id: "minimax-code", name: "MiniMax Code" };

interface ProviderCatalogDaemonClient {
  getLastServerInfoMessage(): {
    features?: {
      gooseProvider?: boolean;
      fxProvider?: boolean;
      hopliteProvider?: boolean;
      plugins?: boolean;
    };
  } | null;
  connect(): Promise<void>;
  close(): Promise<void>;
  getDaemonConfig(): Promise<{ config: { providers?: Record<string, unknown> } }>;
  getProvidersSnapshot(): Promise<{ entries: Array<{ provider: string }> }>;
  patchDaemonConfig(config: { removeProviders?: string[] }): Promise<unknown>;
}

async function removeConfiguredProvider(client: ProviderCatalogDaemonClient, id: string) {
  if ((await client.getDaemonConfig()).config.providers?.[id]) {
    await client.patchDaemonConfig({ removeProviders: [id] });
  }
}

test.describe("ACP provider catalog", () => {
  test(`registers ${ACP_PROVIDER.name} from settings`, async ({ page }) => {
    const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
      clientIdPrefix: "provider-catalog-e2e",
    });
    try {
      await gotoAppShell(page);
      await openSettings(page);
      await openSettingsHost(page, getServerId());
      await openSettingsHostSection(page, getServerId(), "providers");
      await openAddProvider(page);

      await installAcpCatalogProvider(page, ACP_PROVIDER.name);
      await expectProviderInstalledInSettings(page, ACP_PROVIDER.name);
      expect((await client.getProvidersSnapshot()).entries.some(
        (entry) => entry.provider === ACP_PROVIDER.id,
      )).toBe(true);
    } finally {
      await client.patchDaemonConfig({ removeProviders: [ACP_PROVIDER.id] }).catch(() => undefined);
      await client.close().catch(() => undefined);
    }
  });
});

test("adds fx from the catalog with only a config entry", async ({ page }, testInfo) => {
  const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
    clientIdPrefix: "fx-catalog-e2e",
  });
  try {
    expect(client.getLastServerInfoMessage()?.features?.fxProvider).toBe(true);
    await removeConfiguredProvider(client, "fx");
    await gotoAppShell(page);
    await openSettings(page);
    await openSettingsHost(page, getServerId());
    await openSettingsHostSection(page, getServerId(), "providers");
    await openAddProvider(page);

    await findAcpCatalogProvider(page, "fx");
    await page.screenshot({ path: testInfo.outputPath("fx-catalog.png") });
    await installAcpCatalogProvider(page, "fx");
    await expectProviderInstalledInSettings(page, "fx");
    await page.screenshot({ path: testInfo.outputPath("fx-installed.png") });
    expect((await client.getDaemonConfig()).config.providers?.fx).toEqual({ enabled: true });
  } finally {
    await client.patchDaemonConfig({ removeProviders: ["fx"] }).catch(() => undefined);
    await client.close().catch(() => undefined);
  }
});

for (const theme of ["light", "dark"] as const) {
  test(`adds Hoplite from the catalog in ${theme} theme`, async ({ page }, testInfo) => {
    const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
      clientIdPrefix: "hoplite-catalog-e2e",
    });
    try {
      expect(client.getLastServerInfoMessage()?.features?.hopliteProvider).toBe(true);
      await removeConfiguredProvider(client, "hoplite");
      expect(
        (await client.getProvidersSnapshot()).entries.some((entry) => entry.provider === "hoplite"),
      ).toBe(false);
      await page.addInitScript((value) => {
        localStorage.setItem("@pilsner:app-settings", JSON.stringify({ theme: value }));
      }, theme);
      await gotoAppShell(page);
      await openSettings(page);
      await openSettingsHost(page, getServerId());
      await openSettingsHostSection(page, getServerId(), "providers");
      await expect(
        page.getByRole("button", { name: "Hoplite provider details", exact: true }),
      ).toHaveCount(0);
      await openAddProvider(page);
      await findAcpCatalogProvider(page, "Hoplite");
      await page.screenshot({ path: testInfo.outputPath(`hoplite-catalog-${theme}.png`) });
      await installAcpCatalogProvider(page, "Hoplite");
      await expectProviderInstalledInSettings(page, "Hoplite");
      await page.screenshot({ path: testInfo.outputPath(`hoplite-installed-${theme}.png`) });
      expect((await client.getDaemonConfig()).config.providers?.hoplite).toEqual({ enabled: true });
      await writeFile(
        testInfo.outputPath(`hoplite-added-${theme}.json`),
        JSON.stringify(await client.getProvidersSnapshot(), null, 2),
      );
      await removeHoplite(page);
      await expect(
        page.getByRole("button", { name: "Hoplite provider details", exact: true }),
      ).toHaveCount(0);
      // The row leaves the list once Remove is confirmed, before the daemon answers.
      await expect
        .poll(async () => (await client.getDaemonConfig()).config.providers?.hoplite)
        .toBeUndefined();
      await expect
        .poll(async () =>
          (await client.getProvidersSnapshot()).entries.some(
            (entry) => entry.provider === "hoplite",
          ),
        )
        .toBe(false);
      await writeFile(
        testInfo.outputPath(`hoplite-removed-${theme}.json`),
        JSON.stringify(await client.getProvidersSnapshot(), null, 2),
      );
      await openAddProvider(page);
      await findAcpCatalogProvider(page, "Hoplite");
      await page.screenshot({ path: testInfo.outputPath(`hoplite-removed-${theme}.png`) });
      await installAcpCatalogProvider(page, "Hoplite");
      await expectProviderInstalledInSettings(page, "Hoplite");
    } finally {
      await client.patchDaemonConfig({ removeProviders: ["hoplite"] }).catch(() => undefined);
      await client.close().catch(() => undefined);
    }
  });
}

async function removeHoplite(page: import("@playwright/test").Page): Promise<void> {
  await openProviderDetail(page, "Hoplite");
  page.once("dialog", (dialog) => {
    void dialog.accept();
  });
  await page.getByTestId("provider-remove").click();
}

metroTest("legacy ACP catalog blocks Hoplite and registers Goose through the old config", async ({
  page,
}) => {
  metroTest.setTimeout(120_000);
  const bin = await mkdtemp(path.join(tmpdir(), "legacy-acp-catalog-"));
  const probe = path.resolve(__dirname, "../support/fixtures/catalog-acp.cjs");
  let daemon: Awaited<ReturnType<typeof startIsolatedHostDaemon>> | undefined;
  try {
    // The historical daemon launches the configured ACP command to discover models.
    await writeFile(path.join(bin, "goose"), `#!/bin/sh
case "$1" in
  --version) printf 'goose 1.0.0\\n';;
  acp) exec node "${probe}" 1;;
  *) exit 1;;
esac
`, { mode: 0o700 });
    daemon = await startIsolatedHostDaemon("legacy-acp-catalog", {
      publishedVersion: "0.8.0",
      environment: {
        NODE_ENV: "development",
        PATH: `${bin}${path.delimiter}${process.env.PATH ?? ""}`,
      },
    });
    const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
      clientIdPrefix: "legacy-acp-catalog", port: daemon.port,
    });
    try {
      const features = client.getLastServerInfoMessage()?.features;
      expect(features?.hopliteProvider).not.toBe(true);
      expect(features?.gooseProvider).not.toBe(true);
      const before = await client.getDaemonConfig();
      const host = buildSeededHost({
        serverId: daemon.serverId, endpoint: `127.0.0.1:${daemon.port}`,
        nowIso: new Date().toISOString(),
      });
      await page.routeWebSocket(/:(6767)\b/, (socket) => socket.close());
      await page.addInitScript((seed) => {
        localStorage.setItem("@pilsner:e2e", "1");
        localStorage.setItem("@pilsner:daemon-registry", JSON.stringify([seed]));
        localStorage.setItem("@pilsner:onboarding", JSON.stringify({ completedAt: new Date(0).toISOString() }));
      }, host);
      await page.goto(buildSettingsHostSectionRoute(daemon.serverId, "providers"));
      await openAddProvider(page);

      await findAcpCatalogProvider(page, "Hoplite");
      await page.getByRole("button", { name: "Add Hoplite", exact: true }).click({ timeout: 10_000 });
      const toast = page.getByTestId("app-toast-message");
      await expect(toast).toHaveText("Update the host to add Hoplite.");
      await expect(toast).toBeInViewport();
      expect((await client.getDaemonConfig()).config).toEqual(before.config);
      await expect(page.getByRole("button", { name: "Hoplite provider details", exact: true }))
        .toHaveCount(0);

      await installAcpCatalogProvider(page, "goose");
      await expectProviderInstalledInSettings(page, "goose");
      await expect.poll(async () => (await client.getDaemonConfig()).config.providers?.goose)
        .toMatchObject({ extends: "acp", command: ["goose", "acp"] });
    } finally {
      await client.close();
    }
  } finally {
    try {
      await daemon?.close();
    } finally {
      await rm(bin, { recursive: true, force: true });
    }
  }
});

test("model selector excludes Hoplite before opt-in", async ({ page }, testInfo) => {
  const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
    clientIdPrefix: "hoplite-picker",
  });
  const profiles = await seedAgentProfiles([
    { id: "hoplite-picker-anchor", name: "Picker anchor", provider: "mock" },
  ]);
  const workspace = await seedWorkspace({ repoPrefix: "hoplite-picker-" });
  try {
    await removeConfiguredProvider(client, "hoplite");
    await gotoWorkspace(page, workspace.workspaceId);
    await clickNewChat(page);
    await expectComposerVisible(page);
    await openModelPicker(page);
    await expect(page.getByTestId("model-provider-mock")).toBeVisible();
    await expect(page.getByTestId("model-provider-hoplite")).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath("hoplite-model-selector-absent.png") });
    await closeModelPicker(page);
  } finally {
    await workspace.cleanup();
    await profiles.restore();
    await client.close();
  }
});

test("adds bundled goose from the catalog", async ({ page }) => {
  const client = await connectDaemonClient<ProviderCatalogDaemonClient>({
    clientIdPrefix: "goose-catalog-e2e",
  });
  try {
    expect(client.getLastServerInfoMessage()?.features?.gooseProvider).toBe(true);
    await removeConfiguredProvider(client, "goose");
    await gotoAppShell(page);
    await addGooseFromSettings(page, getServerId());
    expect((await client.getDaemonConfig()).config.providers?.goose).toEqual({ enabled: true });
  } finally {
    await removeConfiguredProvider(client, "goose");
    await client.close();
  }
});

async function addGooseFromSettings(page: import("@playwright/test").Page, serverId: string) {
  await openSettings(page);
  await openSettingsHost(page, serverId);
  await openSettingsHostSection(page, serverId, "providers");
  await openAddProvider(page);
  await installAcpCatalogProvider(page, "goose");
  await expectProviderInstalledInSettings(page, "goose");
}
