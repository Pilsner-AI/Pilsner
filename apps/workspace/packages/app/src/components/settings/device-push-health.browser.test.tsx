import React from "react";
import { cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { page, userEvent } from "vitest/browser";

const mock = vi.hoisted(() => ({ read: vi.fn(), request: vi.fn() }));
vi.mock("@/push-notifications", () => ({
  readPushPermission: mock.read, requestPushPermission: mock.request,
}));
vi.mock("@/components/settings", () => ({
  SettingsSection: ({ children }: React.PropsWithChildren) => <section>{children}</section>,
  SettingsCard: ({ children }: React.PropsWithChildren) => <div>{children}</div>,
  SettingsRow: ({ children, hint }: React.PropsWithChildren<{ hint?: string }>) => <div><p>{hint}</p>{children}</div>,
}));
vi.mock("@/components/ui/button", () => ({
  Button: ({ children, onPress, disabled }: React.PropsWithChildren<{ onPress: () => void; disabled?: boolean }>) =>
    <button type="button" disabled={disabled} onClick={onPress}>{children}</button>,
}));
import { DevicePushHealth } from "./device-push-health";
import { trackPushRegistration } from "@/push-notifications/internal/health";

beforeEach(() => { vi.stubGlobal("React", React); mock.read.mockReset(); mock.request.mockReset(); });
afterEach(cleanup);

const removalStates = [[false, "unconfigured"], [true, "blocked"], [true, "unconfigured"]] as const;
it.each(removalStates)("retries only the failed removal (enabled=%s, permission=%s)", async (enabled, permission) => {
  mock.read.mockResolvedValue(permission);
  const remove = vi.fn();
  const register = vi.fn();
  const muted = trackPushRegistration("muted-host", "removal_failed", remove);
  const other = trackPushRegistration("another-host", "failed", register);
  try {
    render(<DevicePushHealth enabled={enabled} />);
    await expect.element(page.getByText(/A host did not confirm removal/)).toBeVisible();
    const retry = page.getByRole("button", { name: "Retry removal" });
    await retry.click();
    expect(remove).toHaveBeenCalledExactlyOnceWith("remove");
    expect(register).not.toHaveBeenCalled();
    expect(mock.request).not.toHaveBeenCalled();
    muted.set("not_registered");
    await expect.element(retry).not.toBeInTheDocument();
  } finally {
    muted.close();
    other.close();
  }
});

it("requires opt-in before the permission prompt or registration retry", async () => {
  mock.read.mockResolvedValue("ask");
  mock.request.mockResolvedValue("allowed");
  const retry = vi.fn();
  const host = trackPushRegistration("browser-fixture", "failed", retry);
  try {
    const { rerender } = render(<DevicePushHealth enabled={false} />);
    const allow = page.getByRole("button", { name: "Allow notifications" });
    await expect.element(allow).toBeDisabled();
    expect(mock.request).not.toHaveBeenCalled();
    expect(retry).not.toHaveBeenCalled();

    rerender(<DevicePushHealth enabled />);
    await expect.element(allow).toBeEnabled();
    (allow.element() as HTMLElement).focus();
    await userEvent.keyboard("{Enter}");
    await expect.element(page.getByRole("button", { name: "Retry registration" })).toBeEnabled();
    expect(mock.request).toHaveBeenCalledOnce();
    expect(retry).toHaveBeenCalledOnce();

    rerender(<DevicePushHealth enabled={false} />);
    await expect.element(page.getByRole("button", { name: "Retry registration" })).toBeDisabled();
  } finally { host.close(); }
});

it("directs blocked permission to the operating system without asking again", async () => {
  mock.read.mockResolvedValue("blocked");
  render(<DevicePushHealth enabled />);
  await expect.element(page.getByRole("button", { name: "Open device settings" })).toBeEnabled();
  await expect.element(page.getByRole("button", { name: "Allow notifications" })).not.toBeInTheDocument();
  expect(mock.request).not.toHaveBeenCalled();
});

it("points users of a build without background alerts to Needs you and their distributor", async () => {
  mock.read.mockResolvedValue("unconfigured");
  const retry = vi.fn();
  const host = trackPushRegistration("missing-firebase", "failed", retry);
  try {
    render(<DevicePushHealth enabled />);
    await expect.element(page.getByText(/cannot receive background alerts.*Needs you.*app distributor/)).toBeVisible();
    await expect.element(page.getByRole("button", { name: "Allow notifications" })).not.toBeInTheDocument();
    await expect.element(page.getByRole("button", { name: "Retry registration" })).not.toBeInTheDocument();
    expect(mock.request).not.toHaveBeenCalled();
    expect(retry).not.toHaveBeenCalled();
  } finally { host.close(); }
});
