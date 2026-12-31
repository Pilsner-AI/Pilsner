import { execFileSync } from "node:child_process";
import { expect } from "@playwright/test";
import { test } from "../support/fixtures";
import { startIsolatedHostDaemon } from "../support/helpers/isolated-host-daemon";
import { startSetupRelay } from "../support/helpers/onboarding";
import { openDevicesPage, openPairDeviceModal } from "../support/helpers/pair-device";

test.use({ actionTimeout: 10_000, screenshot: "off", trace: "off", video: "off" });

test("reviews Interact in Devices before issuing a one-use code", async ({ page }) => {
  const binary = process.env.PILSNER_E2E_BINARY;
  test.skip(process.env.PILSNER_OFFLINE !== "1" || !binary, "Requires isolated Rust hosts and relay");
  const cleanup: Array<() => Promise<void>> = [];
  try {
    const relay = await startSetupRelay(binary!);
    cleanup.push(() => relay.stop());
    const host = await startIsolatedHostDaemon("interact-invite-owner", {
      mutableRelay: { enabled: true, endpoint: relay.endpoint },
    });
    cleanup.push(() => host.close());
    const recipient = await startIsolatedHostDaemon("interact-invite-device");
    cleanup.push(() => recipient.close());
    // Use a synthetic clipboard: preserve the code in the page only until this test redeems it.
    await page.addInitScript(() => {
      let result = "";
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: async (value: string) => { result = value; },
          readText: async () => { const value = result; result = ""; return value; },
        },
      });
    });
    await openDevicesPage(page, host);
    await page.setViewportSize({ width: 390, height: 844 });
    await openPairDeviceModal(page);
    const invite = page.getByTestId("pilsner-pairing-invitation");
    const open = invite.getByTestId("pilsner-interact-pairing-open");
    const review = invite.getByTestId("pilsner-interact-pairing");
    const confirm = review.getByTestId("pilsner-interact-pairing-confirm");
    const copy = review.getByTestId("pilsner-interact-pairing-copy");
    await expect(invite.getByTestId("pilsner-pairing-invitation-generate")).toBeVisible();
    await expect(review).toHaveCount(0);
    await open.click();
    await expect(confirm).toBeVisible();
    await expect(review.getByText(/read eligible workspaces and explicitly queue prompts/)).toBeVisible();
    await expect(review.getByText(/Pairing does not grant workspace membership/)).toBeVisible();
    await expect(copy).toHaveCount(0);
    await expect(review.getByRole("img", { name: "Pairing QR code" })).toHaveCount(0);
    await review.getByTestId("pilsner-interact-pairing-back").click();
    await expect(review).toHaveCount(0);
    await open.click();
    await confirm.click();
    await expect(copy).toBeVisible();
    await review.getByTestId("pilsner-pairing-invitation-qr-toggle").click();
    await expect(review.getByRole("img", { name: "Pairing QR code" })).toBeVisible();
    await copy.click();
    const code = await page.evaluate(() => navigator.clipboard.readText());
    if (!/^pilsner-invite-v1\.[A-Za-z0-9_-]+$/.test(code)) throw new Error("Clipboard did not receive a pairing code");
    const registered = JSON.parse(execFileSync(binary!, [
      "--home", recipient.paseoHome, "--json", "host", "pair", "--name", "Fixture device",
    ], { input: code, encoding: "utf8", timeout: 20_000, stdio: ["pipe", "pipe", "pipe"] }));
    expect(registered.scope).toBe("interact");
    expect(registered.id).toBe(host.serverId);
    await review.getByTestId("pilsner-interact-pairing-back").click();
    await expect(copy).toHaveCount(0);
    await expect(invite.getByTestId("pilsner-pairing-invitation-generate")).toBeVisible();
  } finally {
    for (const close of cleanup.reverse()) await close();
  }
});
