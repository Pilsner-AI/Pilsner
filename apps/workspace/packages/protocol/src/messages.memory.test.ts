import { describe, expect, it } from "vitest";
import { SessionInboundMessageSchema, SessionOutboundMessageSchema } from "./messages.js";
import { WorkspaceMemoryCompactRequestSchema, WorkspaceMemoryCreateRequestSchema, WorkspaceMemorySearchRequestSchema, WorkspaceMemoryExportRequestSchema, WorkspaceMemoryRetentionApplyRequestSchema, WorkspaceMemoryRetentionPreviewRequestSchema } from "./memory.js";

describe("memory wire contracts", () => {
  it("bounds shared searches and projects excerpts without extra fields", () => {
    const scope = { requestId: "req", workspaceId: "w" };
    const access = { type: "workspace.memory.shared.access.request", ...scope };
    expect(SessionInboundMessageSchema.parse(access)).toEqual(access);
    const command = { type: "workspace.memory.shared.search.request", ...scope, query: "fold", limit: 20 };
    expect(SessionInboundMessageSchema.parse(command)).toEqual(command);
    for (const patch of [{ limit: 21 }, { limit: 0 }, { query: "  " }, { query: "a\0b" },
      { query: "é".repeat(129) }]) {
      expect(SessionInboundMessageSchema.safeParse({ ...command, ...patch }).success).toBe(false);
    }
    const hit = { id: "shared-1", title: "Shared note", excerpt: "Fold the panels" };
    expect(SessionInboundMessageSchema.parse({ ...command, scope: "local" })).toEqual(command);
    const reply = (hits: unknown[]) => ({ type: "workspace.memory.shared.search.response", payload: { ...scope, hits } });
    expect(SessionOutboundMessageSchema.parse(reply([hit]))).toEqual(reply([hit]));
    expect(SessionOutboundMessageSchema.parse(reply([{ ...hit, body: "full", sourceSessionId: "private" }])))
      .toEqual(reply([hit]));
    for (const bad of [[{ id: "full", title: "Missing excerpt", body: "full" }], Array(21).fill(hit)]) {
      expect(SessionOutboundMessageSchema.safeParse(reply(bad)).success).toBe(false);
    }
  });
  it("accepts a workspace-local record", () => {
    expect(WorkspaceMemoryCreateRequestSchema.safeParse({ type: "workspace.memory.create.request", requestId: "req-1", record: { id: "memory-1", workspaceId: "wks-1", scope: "workspace", scopeId: "wks-1", title: "Build note", body: "Use the Rust worker", revision: 1, createdAt: "now", updatedAt: "now" } }).success).toBe(true);
  });
  it("bounds search requests", () => {
    expect(WorkspaceMemorySearchRequestSchema.safeParse({ type: "workspace.memory.search.request", requestId: "req-1", workspaceId: "wks-1", query: "rust", limit: 20 }).success).toBe(true);
    expect(WorkspaceMemorySearchRequestSchema.safeParse({ type: "workspace.memory.search.request", requestId: "req-1", workspaceId: "wks-1", query: "" }).success).toBe(false);
  });
  it("keeps compaction scoped and revision-addressable", () => {
    expect(WorkspaceMemoryCompactRequestSchema.safeParse({ type: "workspace.memory.compact.request", requestId: "req-2", expectedRevision: 3, record: { id: "memory-1", workspaceId: "wks-1", scope: "workspace", scopeId: "wks-1", title: "Summary", body: "A cited summary", revision: 3, createdAt: "now", updatedAt: "now", citations: [{ sourceSessionId: "session-1", locator: "turn 4" }] } }).success).toBe(true);
  });
});

describe("memory retention and export", () => {
  const request = { requestId: "memory-request", workspaceId: "wks-1" };

  it("requires an explicit export scope", () => {
    expect(WorkspaceMemoryExportRequestSchema.safeParse({
      ...request, type: "workspace.memory.export.request", scope: "local",
    }).success).toBe(true);
    expect(WorkspaceMemoryExportRequestSchema.safeParse({
      ...request, type: "workspace.memory.export.request", scope: "all",
    }).success).toBe(false);
  });

  it("takes a calendar date for preview and a bounded preview token for apply", () => {
    expect(WorkspaceMemoryRetentionPreviewRequestSchema.safeParse({
      ...request, type: "workspace.memory.retention.preview.request", before: "2024-02-29",
    }).success).toBe(true);
    expect(WorkspaceMemoryRetentionPreviewRequestSchema.safeParse({
      ...request, type: "workspace.memory.retention.preview.request", before: "2023-02-29",
    }).success).toBe(false);
    expect(WorkspaceMemoryRetentionApplyRequestSchema.safeParse({
      ...request, type: "workspace.memory.retention.apply.request", before: "2024-02-29",
    }).success).toBe(false);
    expect(WorkspaceMemoryRetentionApplyRequestSchema.safeParse({
      ...request, type: "workspace.memory.retention.apply.request", previewToken: "x".repeat(65),
    }).success).toBe(false);
  });
});


describe("paired shared memory export wire", () => {
  const scope = { requestId: "request", workspaceId: "selected" };
  const exportGrant = { membershipId: "membership", revision: 2 };
  const row = {
    id: "memory", workspaceId: "selected", scope: "shared", scopeId: "selected",
    title: "Published", body: "Published content", revision: 1,
    createdAt: "2026-12-30", updatedAt: "2026-12-30", promotedAt: "2026-12-30",
  };
  const reply = (records: unknown[]) => ({
    type: "workspace.memory.shared.export.response", payload: { ...scope, exportGrant, scope: "shared", records },
  });

  it("keeps legacy access responses and binds the export request to a membership revision", () => {
    const access = { type: "workspace.memory.shared.access.response", payload: { ...scope, canSearch: true } };
    expect(SessionOutboundMessageSchema.parse(access)).toEqual(access);
    const granted = { ...access, payload: { ...access.payload, exportGrant } };
    expect(SessionOutboundMessageSchema.parse(granted)).toEqual(granted);
    const request = { ...scope, type: "workspace.memory.shared.export.request", exportGrant };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    for (const grant of [undefined, { ...exportGrant, revision: 0 }, { ...exportGrant, revision: 1.2 },
      { ...exportGrant, membershipId: "" }]) {
      expect(SessionInboundMessageSchema.safeParse({ ...request, exportGrant: grant }).success).toBe(false);
    }
    expect(SessionInboundMessageSchema.safeParse({ ...request, scope: "local" }).success).toBe(false);
    expect(SessionOutboundMessageSchema.safeParse({
      ...granted, payload: { ...granted.payload, exportGrant: { ...exportGrant, revision: 0 } },
    }).success).toBe(false);
  });

  it("accepts shared rows without provenance and rejects invalid or mis-scoped rows", () => {
    expect(SessionOutboundMessageSchema.parse(reply([row]))).toEqual(reply([row]));
    expect(SessionOutboundMessageSchema.parse(reply([{ ...row, futureHint: "ignored" }]))).toEqual(reply([row]));
    expect(SessionOutboundMessageSchema.parse(reply([]))).toEqual(reply([]));
    for (const records of [[row, row], [{ ...row, workspaceId: "foreign" }], [{ ...row, scopeId: "foreign" }],
      [{ ...row, scope: "workspace" }], [{ ...row, promotedAt: "  " }], [{ ...row, promotedAt: null }],
      [{ ...row, sourceSessionId: "excluded" }], [{ ...row, sourceArtifactId: "excluded" }],
      [{ ...row, citations: [] }], Array.from({ length: 257 }, (_, i) => ({ ...row, id: "record-" + i }))]) {
      expect(SessionOutboundMessageSchema.safeParse(reply(records)).success).toBe(false);
    }
  });

  it("enforces the compact array byte limit, including UTF-8 and JSON escapes", () => {
    const bytes = (body: string) => new TextEncoder().encode(JSON.stringify([{ ...row, body }])).length;
    // Include a two-byte character and a two-byte escaped character.
    const exact = "é".repeat(10) + '"'.repeat(10) + "x".repeat(48 * 1024 - bytes("é".repeat(10) + '"'.repeat(10)));
    expect(bytes(exact)).toBe(48 * 1024);
    expect(SessionOutboundMessageSchema.safeParse(reply([{ ...row, body: exact }])).success).toBe(true);
    expect(SessionOutboundMessageSchema.safeParse(reply([{ ...row, body: exact + "é" }])).success).toBe(false);
  });
});
