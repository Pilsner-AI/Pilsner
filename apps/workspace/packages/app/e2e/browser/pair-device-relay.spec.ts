import { createHostClient } from "@getpaseo/client/node";
import { expect } from "@playwright/test";
import { spawn } from "node:child_process";
import path from "node:path";
import { once } from "node:events";
import { killProcessTree } from "../support/helpers/spawn-node";
import { rustHostTicket } from "../support/helpers/rust-host";
import { test } from "../support/fixtures";
import { startTailscaleTestDaemon } from "../support/helpers/tailscale-daemon";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import {
  cancelTailscaleTurnOff,
  confirmTailscaleTurnOff,
  connectThroughTailscale,
  disableTailscale,
  enableTailscale,
  expectTailscaleAddress,
  expectTailscaleAvailable,
  expectTailscaleRowLoadsOn,
  expectTailscaleUnavailable,
  observeDaemonStatusPolling,
  openSetupMobileStep,
  refreshTailscaleAvailability,
  slowConnectionToHost,
  expectTailscaleUpdateRequired,
  expectConnectedClientRow,
  expandConnectedClientRow,
  openDevicesPage,
  openPairDeviceModal,
  preparePairingHost,
  returnFromRelayToWaysToConnect,
} from "../support/helpers/pair-device";

async function startLocalRelay() {
  const cli = process.env.PILSNER_E2E_BINARY;
  if (!cli) throw new Error("This qualification needs the Rust daemon and relay binaries");
  const child = spawn(path.join(path.dirname(cli), "pilsner-relay"), ["--listen", "127.0.0.1:0"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  const abort = new AbortController();
  const signal = AbortSignal.any([abort.signal, AbortSignal.timeout(5000)]);
  try {
    const [chunk] = await Promise.race([
      once(child.stderr!, "data", { signal }),
      once(child, "exit", { signal }).then(() => {
        throw new Error("Local relay failed to start");
      }),
    ]);
    const endpoint = /listening on (127\.0\.0\.1:\d+)/u.exec(String(chunk))?.[1];
    if (!endpoint) throw new Error("Local relay did not publish its loopback endpoint");
    return { endpoint, close: () => killProcessTree(child) };
  } catch (error) {
    await killProcessTree(child);
    throw error;
  } finally {
    abort.abort();
  }
}

async function expectNativeInvitation(page: import("@playwright/test").Page) {
  const invite = page.getByTestId("pilsner-pairing-invitation");
  await expect(invite.getByTestId("pilsner-pairing-invitation-copy")).toHaveCount(0);
  await invite.getByTestId("pilsner-pairing-invitation-generate").click();
  await expect(invite.getByTestId("pilsner-pairing-invitation-copy")).toBeVisible();
  await expect(invite.getByRole("img", { name: "Pairing QR code" })).toHaveCount(0);
  await invite.getByTestId("pilsner-pairing-invitation-qr-toggle").click();
  const qr = invite.getByRole("img", { name: "Pairing QR code" });
  await expect(qr).toBeVisible();
  const tile = await invite.getByTestId("pilsner-pairing-invitation-qr").boundingBox();
  const code = await qr.boundingBox();
  expect(tile && code && code.width <= tile.width && code.height <= tile.height).toBe(true);
}

test("lists authenticated devices and navigates the self-hosted invitation", async ({ page }) => {
  const relay = await startLocalRelay();
  const password = "synthetic-pair-device-password";
  const daemon = await startIsolatedHostDaemon("pair-device-connected-clients", {
    password,
    mutableRelay: { enabled: true, endpoint: relay.endpoint },
  });
  const viewer = createHostClient(`127.0.0.1:${daemon.port}`, {
    clientId: "cid_e2e_phone_viewer",
    clientType: "mobile",
    appVersion: "0.18.1",
    clientInfo: { name: "Test Phone", platform: "ios" },
    password,
    reconnect: { enabled: false },
  });
  const forged = createHostClient(`127.0.0.1:${daemon.port}`, {
    clientId: "cid_e2e_forged",
    clientType: "mobile",
    localCredential: () => rustHostTicket(daemon.port),
    sessionPermissions: ["daemon.read", "workspace.read"],
    reconnect: { enabled: false },
  });
  try {
    await openDevicesPage(page, daemon);
    await expectConnectedClientRow(page, /^(Chrome on |This device)/, "Full access");
    await expandConnectedClientRow(page, /^(Chrome on |This device)/);
    const card = page.getByTestId("devices-connected-clients-card");
    await expect(card.getByText("IP address", { exact: true })).toHaveCount(0);
    await expect(card.getByText("access.manage", { exact: true })).toHaveCount(0);

    await viewer.connect();
    await expect(card.getByRole("button", { name: "Test Phone", exact: true })).toBeVisible();
    await expect(viewer.listConnectedClients()).rejects.toThrow();
    await expect(forged.connect()).rejects.toThrow();
    await viewer.close();
    await expect(card.getByRole("button", { name: "Test Phone", exact: true })).toHaveCount(0);

    await openPairDeviceModal(page);
    await expectNativeInvitation(page);
    await returnFromRelayToWaysToConnect(page);

    await test.step("keeps the pairing QR code inside its compact tile", async () => {
      await page.keyboard.press("Escape");
      await page.setViewportSize({ width: 320, height: 568 });
      await openPairDeviceModal(page);
      await expectNativeInvitation(page);
    });
  } finally {
    await viewer.close();
    await forged.close();
    await daemon.close();
    await relay.close();
  }
});

test("opens relay consent in browser web", async ({ page }) => {
  const relay = await startLocalRelay();
  const daemon = await startIsolatedHostDaemon("pair-device-browser-relay-off", {
    mutableRelay: { enabled: false, endpoint: relay.endpoint },
  });
  try {
    await preparePairingHost(page, daemon);
    await openPairDeviceModal(page);
    const invite = page.getByTestId("pilsner-pairing-invitation");
    await expect(invite.getByText("Enable relay?", { exact: true })).toBeVisible();
    await expect(invite.getByText(/end-to-end encrypted/)).toBeVisible();
    await expect(invite.getByTestId("pilsner-pairing-invitation-copy")).toHaveCount(0);
    await invite.getByRole("button", { name: "Enable relay", exact: true }).click();
    await expectNativeInvitation(page);
  } finally {
    await daemon.close();
    await relay.close();
  }
});

test("asks for a host update when the daemon omits Tailscale support", async ({
  page,
  baseURL,
}) => {
  test.skip(process.platform !== "linux", "Uses the isolated Rust Tailscale fixture");
  if (!baseURL) throw new Error("Expected the app base URL");
  const daemon = await startTailscaleTestDaemon(baseURL, { supported: false });
  try {
    await preparePairingHost(page, daemon);
    await expectTailscaleUpdateRequired(page);
  } finally {
    await daemon.close();
  }
});

test("turns Tailscale on and off from Devices, asking first over Tailscale", async ({
  page,
  baseURL,
}, testInfo) => {
  test.skip(process.platform !== "linux", "Uses a second IPv4 loopback address");
  // The journey opens Devices or the setup six times, two of them over a slowed connection.
  test.setTimeout(180_000);
  if (!baseURL) throw new Error("Expected the app base URL");
  const daemon = await startTailscaleTestDaemon(baseURL);
  try {
    await preparePairingHost(page, daemon);
    await enableTailscale(page);
    await expectTailscaleAddress(page, daemon.tailscaleAddress);
    await page.screenshot({ path: testInfo.outputPath("devices.png") });

    await test.step("While its status loads, the row never shows Tailscale off", async () => {
      const address = daemon.tailscaleAddress;
      await expectTailscaleRowLoadsOn(page, address, () => openSetupMobileStep(page, daemon));
      const restoreSpeed = await slowConnectionToHost(page, daemon.port, 150);
      await expectTailscaleRowLoadsOn(page, address, () => preparePairingHost(page, daemon));
      await test.step("Turning Tailscale off and back on settles over a slow connection", async () => {
        await disableTailscale(page, address);
        await enableTailscale(page);
        await expectTailscaleAddress(page, address);
      });
      restoreSpeed();
    });

    await disableTailscale(page, daemon.tailscaleAddress);

    await test.step("Over Tailscale, turning it off asks first and Cancel changes nothing", async () => {
      await enableTailscale(page);
      await connectThroughTailscale(page, daemon);
      await cancelTailscaleTurnOff(page, daemon.tailscaleAddress);
    });
    await test.step("Confirming turns it off and cuts this connection", async () => {
      await confirmTailscaleTurnOff(page, daemon.tailscaleAddress);
    });
  } finally {
    await daemon.close();
  }
});

test("refreshes Tailscale availability in place after Tailscale starts", async ({
  page,
  baseURL,
}) => {
  test.skip(process.platform !== "linux", "Uses a second IPv4 loopback address");
  test.setTimeout(120_000);
  if (!baseURL) throw new Error("Expected the app base URL");
  const daemon = await startTailscaleTestDaemon(baseURL, { initialAvailable: false });
  const statusPolling = observeDaemonStatusPolling(page, daemon.port);
  try {
    await preparePairingHost(page, daemon);
    await expectTailscaleUnavailable(page);

    await test.step("Refreshing while still unavailable shows progress and stays unavailable", async () => {
      const restoreSpeed = await slowConnectionToHost(page, daemon.port, 250);
      await preparePairingHost(page, daemon);
      await expectTailscaleUnavailable(page);
      await refreshTailscaleAvailability(page);
      await page.getByRole("button", { name: "Refreshing...", exact: true }).waitFor();
      await expectTailscaleUnavailable(page);
      restoreSpeed();
    });

    await test.step("Refreshing after Tailscale starts enables the switch in place", async () => {
      await statusPolling.waitForFreshPollWindow();
      await daemon.setTailscaleAvailable(true);
      const refreshRequest = statusPolling.waitForStatusRequest(1_000);
      await refreshTailscaleAvailability(page);
      await refreshRequest;
      await expectTailscaleAvailable(page, { timeout: 1_000 });
      await enableTailscale(page);
      await expectTailscaleAddress(page, daemon.tailscaleAddress);
      await disableTailscale(page, daemon.tailscaleAddress);
    });

    await test.step("Setup mobile step also refreshes Tailscale availability in place", async () => {
      await daemon.setTailscaleAvailable(false);
      await openSetupMobileStep(page, daemon);
      await expectTailscaleUnavailable(page);
      await statusPolling.waitForFreshPollWindow();
      await daemon.setTailscaleAvailable(true);
      const refreshRequest = statusPolling.waitForStatusRequest(1_000);
      await refreshTailscaleAvailability(page);
      await refreshRequest;
      await expectTailscaleAvailable(page, { timeout: 1_000 });
    });
  } finally {
    await daemon.close();
  }
});
