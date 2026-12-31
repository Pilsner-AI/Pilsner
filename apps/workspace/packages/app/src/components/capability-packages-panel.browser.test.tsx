import { act, cleanup, render, screen } from "@testing-library/react";
import type { DaemonClient } from "@getpaseo/client";
import type { CapabilityPackageManifest } from "@getpaseo/protocol/capability-package";
import { afterEach, expect, it, vi } from "vitest";
import { page } from "vitest/browser";
import { CapabilityPackagesPanel } from "./capability-packages-panel";
import { PairedPackageInventory } from "./paired-package-inventory";
import type { RelayLink, RelayOperations } from "@/devices/native-relay-link-contract";

afterEach(cleanup);

const screenshotPath = (import.meta as { env?: Record<string, string | undefined> }).env
  ?.VITE_PACKAGE_CATALOG_QA_DIR;
async function capture(name: string) {
  if (screenshotPath) await page.screenshot({ path: screenshotPath + "/" + name + ".png" });
}

const workspaceId = "workspace-fixture";
const first: CapabilityPackageManifest = {
  id: "fixture-review", version: "1.0.0", trust: "explicit", scope: "workspace", workspaceId,
  description: "Synthetic workspace catalog entry",
  capabilities: ["filesystem:read"], digest: "manual:fixture-review:1.0.0", enabled: true,
  installedAt: "2026-12-30T00:00:00Z",
};
const panel = (client: Partial<DaemonClient>, connected = true, visible = true) => (
  <CapabilityPackagesPanel client={client as DaemonClient} workspaceId={workspaceId} connected={connected}
    visible={visible} onClose={() => {}} />
);
const passwordDenial = "A host password does not grant access to trusted packages. Open this workspace on the host to manage packages.";

const inventoryEntry = { id: first.id, version: first.version, enabled: true, pinned: false };
const inventoryDenied = "Package inventory is unavailable. Ask the workspace owner for access.";
const click = (name: string) => page.getByRole("button", { name, exact: true }).click();

it("uses the paired desktop inventory without fetching full manifests, locks or admin controls", async () => {
  const inventory = vi.fn(async (_id, requestId) => ({
    requestId, workspaceId, hasMore: false, packages: [inventoryEntry],
  }));
  const list = vi.fn();
  const lock = vi.fn();
  render(panel({
    getLastServerInfoMessage: vi.fn().mockReturnValue({ serverId: "host", pairedPackageInventory: 1 }),
    getWorkspacePackageInventory: inventory, listCapabilityPackages: list, getCapabilityPackageLock: lock,
  }));
  await click("Open shared packages");
  expect(await screen.findByText("Enabled \u00b7 Not pinned")).toBeVisible();
  expect(screen.queryByRole("button", { name: /Install|Disable|Rollback|Trust/i })).toBeNull();
  inventory.mockImplementationOnce(async (_id, requestId) => ({
    requestId, workspaceId, hasMore: false, packages: [{ ...inventoryEntry, pinned: true }],
  }));
  await click("Refresh package inventory");
  expect(await screen.findByText("Enabled \u00b7 Pinned")).toBeVisible();
  inventory.mockRejectedValueOnce(new Error("sensitive transport details"));
  await click("Refresh package inventory");
  expect(await screen.findByText(inventoryDenied)).toBeVisible();
  expect(screen.queryByText("sensitive transport details")).toBeNull();
  expect(screen.queryByText(/fixture-review/)).toBeNull();
  expect(list).not.toHaveBeenCalled();
  expect(lock).not.toHaveBeenCalled();
});

type InventoryInput = { op: "packageInventory" } & RelayOperations["packageInventory"]["input"];

it.each(["workspace", "receipt", "duplicate"])("denies a mismatched native package %s", async kind => {
  const lost = vi.fn();
  const link = vi.fn(async ({ request }: InventoryInput) => ({
    ok: true, result: { type: "workspace.packages.inventory.response", payload: {
      workspaceId: kind === "workspace" ? "other" : workspaceId,
      requestId: kind === "receipt" ? "previous" : request.requestId,
      packages: kind === "duplicate" ? [inventoryEntry, inventoryEntry] : [inventoryEntry], hasMore: false,
    } },
  }));
  render(<PairedPackageInventory link={link as RelayLink} workspaceId={workspaceId} registrationId="device" onAccessLost={lost} />);
  await click("Open shared packages");
  await screen.findByText(inventoryDenied);
  expect(screen.queryByText(/fixture-review/)).toBeNull();
  expect(lost).toHaveBeenCalledOnce();
  expect(link.mock.calls[0][0]).toEqual({ op: "packageInventory", registrationId: "device", request: {
    type: "workspace.packages.inventory.request", workspaceId, requestId: expect.any(String),
  } });
});

it("discards late inventory on device change", async () => {
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  const link = vi.fn(async ({ request }: InventoryInput) => {
    await hold;
    return { ok: true, result: { type: "workspace.packages.inventory.response", payload: {
      workspaceId, requestId: request.requestId, packages: [inventoryEntry], hasMore: false,
    } } };
  });
  const catalog = (registrationId: string) => <PairedPackageInventory link={link as RelayLink}
    workspaceId={workspaceId} registrationId={registrationId} />;
  const view = render(catalog("previous"));
  await click("Open shared packages");
  view.rerender(catalog("new"));
  await act(async () => { release(); await hold; });
  expect(screen.queryByText(/fixture-review/)).toBeNull();
  expect(screen.getByRole("button", { name: "Open shared packages" })).toBeVisible();
});

it("hides package actions after password refusal and offers an accessible recovery at phone width", async () => {
  await page.viewport(320, 740);
  const list = vi.fn().mockRejectedValueOnce(new Error("collaboration requires an authenticated subject"))
    .mockResolvedValue({ packages: [first], canManageSigners: false });
  const client = { listCapabilityPackages: list, getCapabilityPackageLock: vi.fn().mockResolvedValue({ lock: null }) };
  render(panel(client));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toBe(passwordDenial);
  expect(screen.queryByRole("button", { name: "Install explicit manifest" })).toBeNull();
  expect(screen.queryByLabelText("Signed manifest JSON")).toBeNull();
  const close = screen.getByRole("button", { name: "Close capability packages" });
  expect(close.getBoundingClientRect().width).toBeGreaterThanOrEqual(44);
  expect(close.getBoundingClientRect().height).toBeGreaterThanOrEqual(44);

  await capture("password-refused");
  await page.getByRole("button", { name: "Refresh packages" }).click();
  const installed = await screen.findByRole("heading", { name: "fixture-review v1.0.0" });
  expect(installed).toBeVisible();
  expect(installed.compareDocumentPosition(screen.getByText("Install a signed manifest")) &
    Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(list).toHaveBeenCalledTimes(2);
  await capture("catalog-recovered");

  list.mockRejectedValueOnce(new Error("workspace collaboration membership revoked"));
  await page.getByRole("button", { name: "Refresh packages" }).click();
  expect((await screen.findByRole("alert")).textContent).toBe(
    "Could not load trusted packages. Refresh to check access and try again.",
  );
  expect(screen.queryByRole("heading", { name: "fixture-review v1.0.0" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Install explicit manifest" })).toBeNull();
});

it("ignores an old client's packages and clears the catalog on disconnect", async () => {
  let finish!: (value: { packages: CapabilityPackageManifest[] }) => void;
  const oldList = new Promise<{ packages: CapabilityPackageManifest[] }>(resolve => { finish = resolve; });
  const original = { listCapabilityPackages: vi.fn().mockReturnValue(oldList),
    getCapabilityPackageLock: vi.fn().mockResolvedValue({ lock: null }) };
  const next = { listCapabilityPackages: vi.fn().mockResolvedValue({ packages: [] }),
    getCapabilityPackageLock: vi.fn().mockResolvedValue({ lock: null }) };
  const view = render(panel(original));
  await screen.findByLabelText("Loading trusted packages");
  view.rerender(panel(next));
  await screen.findByText("No packages are installed for this workspace.");
  await act(async () => { finish({ packages: [first] }); await oldList; });
  expect(screen.queryByRole("heading", { name: "fixture-review v1.0.0" })).toBeNull();
  view.rerender(panel(next, false));
  expect(screen.getByText("Reconnect to view trusted packages.")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Refresh packages" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Install explicit manifest" })).toBeNull();
});
