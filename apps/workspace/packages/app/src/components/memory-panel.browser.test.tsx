import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { page } from "vitest/browser";
import type { DaemonClient } from "@getpaseo/client";
import type { MemoryRecord } from "@getpaseo/protocol/memory";
import { afterEach, expect, it, vi } from "vitest";
import { MemoryPanel } from "./memory-panel";
import { SharedMemorySearch } from "./shared-memory-search";
import type { RelayLink, RelayOperations } from "@/devices/native-relay-link-contract";

vi.mock("@/runtime/host-runtime", () => ({
  useHostRuntimeSnapshot: () => ({ connectionEpoch: 1 }),
}));

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const workspaceId = "selected-workspace";
const note: MemoryRecord = {
  id: "selected-memory", workspaceId, scope: "workspace", scopeId: workspaceId,
  title: "Synthetic memory", body: "Diagnostic evidence", revision: 2,
  createdAt: "2026-12-29T00:00:00Z", updatedAt: "2026-12-29T00:00:00Z", citations: [],
};
const granted = {
  canSearch: true, canCreateLocal: false, canExportLocal: true, canExportShared: false,
  canCompact: false, canPromote: false, canDelete: true, canRetainLocal: false,
};
const mount = (client: Partial<DaemonClient>) => render(
  <MemoryPanel serverId="fixture-host" client={client as DaemonClient} workspaceId={workspaceId}
    connected visible onClose={() => {}} />,
);

const excerpt = { id: "shared-1", title: "Published note", excerpt: "Build on the staging host." };
const denied = "Shared memory is unavailable. Ask the workspace owner for access.";
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const searchBox = () => page.getByRole("textbox", { name: "Search shared notes" });

it("uses only the read-only paired desktop API and drops results when access changes", async () => {
  const local = vi.fn();
  const search = vi.fn(async ({ requestId }) => ({ workspaceId, requestId, hits: [excerpt] }));
  const access = vi.fn(async (_scope, requestId) => ({ workspaceId, requestId, canSearch: true }));
  mount({
    getLastServerInfoMessage: vi.fn().mockReturnValue({ serverId: "fixture-host", pairedSharedMemory: 1 }),
    getMemoryAccess: local, getSharedMemoryAccess: access, searchSharedMemory: search,
  });
  click("Open shared memory");
  await searchBox().fill(" staging ");
  click("Search memory");
  expect(await screen.findByText(excerpt.excerpt)).toBeVisible();
  expect(search.mock.calls[0][0]).toMatchObject({ workspaceId, query: "staging", limit: 12 });
  expect(screen.queryByRole("button", { name: /export|delete|promote|compact/i })).toBeNull();
  access.mockImplementationOnce(async (_id, requestId) => ({ workspaceId, requestId, canSearch: false }));
  await page.getByRole("button", { name: "Refresh memory access" }).click();
  expect(access).toHaveBeenCalledTimes(2);
  await screen.findByText(denied);
  expect(screen.queryByText(excerpt.title)).toBeNull();
  expect(screen.queryByLabelText("Search shared notes")).toBeNull();
  expect(local).not.toHaveBeenCalled();
});

type Input = { op: "memory" } & RelayOperations["memory"]["input"];
function memoryLink() {
  return vi.fn(async ({ request }: Input) => {
    const scope = { requestId: request.requestId, workspaceId: request.workspaceId };
    const access = request.type === "workspace.memory.shared.access.request";
    const type = access ? "workspace.memory.shared.access.response" : "workspace.memory.shared.search.response";
    const payload = { ...scope, ...(access ? { canSearch: true } : { hits: [excerpt] }) };
    return { ok: true, result: { type, payload } };
  });
}

it("ignores an in-flight native search when the device route changes", async () => {
  const link = memoryLink();
  const panel = (id: string) => <SharedMemorySearch link={link as RelayLink} registrationId={id} workspaceId={workspaceId} />;
  const view = render(panel("first"));
  click("Open shared memory");
  await searchBox().fill("staging");
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  link.mockImplementationOnce(async input => { await pending; return memoryLink()(input); });
  click("Search memory");
  expect(link.mock.calls[1][0].registrationId).toBe("first");
  view.rerender(panel("second"));
  await act(async () => { finish(); await pending; });
  expect(screen.queryByText(excerpt.title)).toBeNull();
  expect(screen.queryByLabelText("Search shared notes")).toBeNull();
  click("Open shared memory");
  await searchBox().fill("staging");
  click("Search memory");
  expect(await screen.findByText(excerpt.title)).toBeVisible();
  expect(link.mock.calls.at(-1)?.[0].registrationId).toBe("second");
});

it.each(["request", "workspace", "record"])("rejects an unexpected paired %s and suppresses transport details", async kind => {
  const link = memoryLink();
  const lost = vi.fn();
  render(<SharedMemorySearch link={link as RelayLink} workspaceId={workspaceId} registrationId="first" onAccessLost={lost} />);
  click("Open shared memory");
  await searchBox().fill("staging");
  link.mockImplementationOnce(async input => {
    const reply = await memoryLink()(input);
    const payload = reply.result.payload;
    if (kind === "request") payload.requestId = "old";
    if (kind === "workspace") payload.workspaceId = "foreign";
    if (kind === "record") Object.assign(payload, { hits: [{ id: excerpt.id, title: excerpt.title, body: "private content" }] });
    return reply;
  });
  click("Search memory");
  expect(await screen.findByText(denied)).toBeVisible();
  expect(screen.queryByText(excerpt.title)).toBeNull();
  expect(screen.queryByText("private content")).toBeNull();
  expect(lost).toHaveBeenCalledOnce();
});

it("keeps denied memory controls hidden and shows a useful notice", async () => {
  const refusal = "collaboration requires an authenticated subject";
  mount({ getMemoryAccess: vi.fn().mockRejectedValue(new Error(refusal)) });
  await screen.findByText("A host password does not grant access to workspace memory. Open this workspace on the host to manage its memory.");
  expect(screen.queryByText(refusal)).toBeNull();
  expect(screen.queryByRole("button", { name: /export|delete/i })).toBeNull();
  expect(screen.queryByLabelText("Memory search")).toBeNull();
});

it("refuses an export containing notes from another workspace", async () => {
  mount({
    getMemoryAccess: vi.fn().mockResolvedValue(granted),
    exportMemory: vi.fn().mockResolvedValue({
      workspaceId, scope: "local", records: [{ ...note, workspaceId: "other-workspace" }],
    }),
  });
  fireEvent.click(await screen.findByRole("button", { name: "Export local notes" }));
  await screen.findByText("The host returned notes outside this export scope.");
});

it("keeps the note when the host does not confirm the revision-bound deletion", async () => {
  const deleteMemory = vi.fn().mockResolvedValue({ memoryId: note.id, deleted: false });
  mount({
    getMemoryAccess: vi.fn().mockResolvedValue(granted),
    searchMemory: vi.fn().mockResolvedValue({ workspaceId, hits: [{ record: note, snippet: note.body, rank: 0 }] }),
    deleteMemory,
  });
  fireEvent.change(await screen.findByLabelText("Memory search"), { target: { value: "Synthetic" } });
  fireEvent.click(screen.getByRole("button", { name: "Search" }));
  fireEvent.click(await screen.findByRole("button", { name: "Delete Synthetic memory" }));
  fireEvent.click(screen.getByRole("button", { name: "Confirm note deletion" }));
  await screen.findByText("The host did not confirm this note was deleted.");
  expect(deleteMemory).toHaveBeenCalledWith(note.id, 2);
  expect(screen.getByText(note.title)).toBeVisible();
});


const exportGrant = { membershipId: "device-admin", revision: 7 };
const projected = {
  id: "shared-note", workspaceId, scope: "shared", scopeId: workspaceId, title: "Approved note",
  body: "Synthetic published note text", revision: 2, createdAt: "2026-12-29", updatedAt: "2026-12-30",
  promotedAt: "2026-12-30",
};
type ExportInput = Extract<Input["request"], { type: "workspace.memory.shared.export.request" }>;
const exportReply = (request: ExportInput, overrides: Record<string, unknown> = {}) => ({
  requestId: request.requestId, workspaceId: request.workspaceId, exportGrant: request.exportGrant,
  scope: "shared", records: [projected], ...overrides,
});
const transfer = () => {
  const blob = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:fixture");
  const anchor = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  return { blob, anchor };
};

it("only downloads the projected shared notes after a paired admin explicitly confirms", async () => {
  const { blob, anchor } = transfer();
  const access = vi.fn(async (_workspace, requestId) => ({ requestId, workspaceId, canSearch: true, exportGrant }));
  const exportNotes = vi.fn(async (request: ExportInput) => exportReply(request));
  mount({
    getLastServerInfoMessage: vi.fn().mockReturnValue({ serverId: "fixture-host", pairedSharedMemory: 1 }),
    getSharedMemoryAccess: access, exportSharedMemory: exportNotes as unknown as DaemonClient["exportSharedMemory"],
  });
  click("Open shared memory");
  await screen.findByRole("button", { name: "Export shared notes" });
  await searchBox().fill("staging");
  click("Export shared notes");
  expect(screen.getByText("Export all shared notes?")).toBeVisible();
  expect(screen.queryByLabelText("Search shared notes")).toBeNull();
  expect(screen.getByText(/excludes private notes, source metadata and citations/i)).toBeVisible();
  expect(screen.queryByRole("button", { name: "Export local notes" })).toBeNull();
  click("Cancel export");
  expect(screen.getByLabelText("Search shared notes")).toHaveValue("staging");
  expect(exportNotes).not.toHaveBeenCalled();
  expect(blob).not.toHaveBeenCalled();

  click("Export shared notes");
  click("Confirm shared export");
  await vi.waitFor(() => expect(anchor).toHaveBeenCalledOnce());
  expect(exportNotes).toHaveBeenCalledWith(expect.objectContaining({ workspaceId, exportGrant }));
  const file = blob.mock.calls[0][0] as Blob;
  expect(file.type).toBe("application/json");
  expect(JSON.parse(await file.text())).toEqual({ formatVersion: 1, workspaceId, scope: "shared", records: [projected] });
});

function adminLink(overrides: Record<string, unknown> = {}) {
  return vi.fn(async ({ request }: Input) => {
    if (request.type !== "workspace.memory.shared.export.request") {
      const reply = await memoryLink()({ op: "memory", request, registrationId: "ignored" });
      if (request.type === "workspace.memory.shared.access.request") Object.assign(reply.result.payload, { exportGrant });
      return reply;
    }
    return { ok: true, result: { type: "workspace.memory.shared.export.response", payload: exportReply(request, overrides) } };
  });
}

it.each([
  ["request ID", { requestId: "stale" }],
  ["workspace", { workspaceId: "foreign" }],
  ["membership revision", { exportGrant: { ...exportGrant, revision: 6 } }],
  ["membership ID", { exportGrant: { ...exportGrant, membershipId: "other" } }],
  ["mis-scoped record", { records: [{ ...projected, scopeId: "other" }] }],
  ["duplicate", { records: [projected, projected] }],
  ["source metadata", { records: [{ ...projected, sourceSessionId: "excluded" }] }],
  ["oversized body", { records: [{ ...projected, body: "é".repeat(25_000) }] }],
])("suppresses native-route export with an invalid %s", async (_kind, overrides) => {
  const { blob } = transfer();
  const link = adminLink(overrides);
  render(<SharedMemorySearch link={link as RelayLink} workspaceId={workspaceId} registrationId="first" />);
  click("Open shared memory");
  await screen.findByRole("button", { name: "Export shared notes" });
  click("Export shared notes");
  click("Confirm shared export");
  expect(await screen.findByText("Could not export shared notes. Refresh memory access and try again.")).toBeVisible();
  expect(blob).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "Export shared notes" })).toBeNull();
});

it.each(["registration", "workspace", "refresh"])("discards a pending export on %s change", async change => {
  const { blob } = transfer();
  const link = adminLink();
  const panel = (registrationId: string, workspace: string) =>
    <SharedMemorySearch link={link as RelayLink} workspaceId={workspace} registrationId={registrationId} />;
  const view = render(panel("first", workspaceId));
  click("Open shared memory");
  await screen.findByRole("button", { name: "Export shared notes" });
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  link.mockImplementationOnce(async input => { await pending; return adminLink()(input); });
  click("Export shared notes");
  click("Confirm shared export");
  if (change === "registration") view.rerender(panel("second", workspaceId));
  if (change === "workspace") view.rerender(panel("first", "second"));
  if (change === "refresh") {
    link.mockImplementationOnce(memoryLink());
    click("Refresh memory access");
    await screen.findByRole("textbox", { name: "Search shared notes" });
  }
  await act(async () => { finish(); await pending; });
  expect(blob).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "Confirm shared export" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Export shared notes" })).toBeNull();
});

it("requires search authorization as well as a valid export grant", async () => {
  const link = memoryLink();
  link.mockImplementationOnce(async input => {
    const reply = await memoryLink()(input);
    Object.assign(reply.result.payload, { canSearch: false, exportGrant });
    return reply;
  });
  render(<SharedMemorySearch link={link as RelayLink} workspaceId={workspaceId} registrationId="first" />);
  click("Open shared memory");
  await screen.findByText(denied);
  expect(screen.queryByRole("button", { name: "Export shared notes" })).toBeNull();
});
