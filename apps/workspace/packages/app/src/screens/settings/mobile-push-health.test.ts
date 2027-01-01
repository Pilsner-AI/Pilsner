import { expect, it } from "vitest";
import { describeDeliveryHealth } from "./mobile-push-health";

const base = { mode: "socket" as const, providerReceipts: true, status: { devices: 1, pending: 0, receipts: 0, handedOff: 0, accepted: 2, failed: 0, lastError: null } };

it("does not represent provider acceptance as device delivery or render untrusted error strings", () => {
  const unknown = describeDeliveryHealth({ ...base, status: { ...base.status, lastError: "private-device-token" } }, true);
  expect(unknown).toMatch(/2 accepted by provider.*do not confirm device delivery/);
  expect(unknown).not.toContain("private-device-token");
  expect(describeDeliveryHealth({ ...base, status: { ...base.status, lastError: "invalid_device" } }, true)).toContain("Retry registration on the affected device");
});

it("gives actionable checks for send rejection without reporting a confirmed mismatch", () => {
  const health = (lastError: string) =>
    describeDeliveryHealth({ ...base, status: { ...base.status, failed: 1, lastError } }, true);
  expect(health("invalid_credentials")).toContain("Firebase project in the installed Android build");
  expect(health("provider_rejected")).toContain("APNs topic and sandbox or production endpoint");
  expect(health("provider_rejected")).not.toContain("Retry registration");
});

it("distinguishes offline, disabled, and no registered device", () => {
  expect(describeDeliveryHealth(base, false)).toMatch(/Reconnect/);
  expect(describeDeliveryHealth({ ...base, mode: "expo" }, true)).toMatch(/retired/);
  expect(describeDeliveryHealth({ ...base, mode: "off" }, true)).toMatch(/not sending mobile alerts/);
  expect(describeDeliveryHealth({ ...base, status: { ...base.status, devices: 0, accepted: 0 } }, true)).toMatch(/No devices are registered/);
});
