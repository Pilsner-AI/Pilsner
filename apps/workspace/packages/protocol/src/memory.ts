import { z } from "zod";

export const MemoryScopeSchema = z.enum(["workspace", "session", "agent", "provider", "shared"]);
export const MemoryCitationSchema = z.object({ sourceSessionId: z.string().nullable().optional(), sourceArtifactId: z.string().nullable().optional(), locator: z.string().min(1).max(512) });
export type MemoryCitation = z.infer<typeof MemoryCitationSchema>;
export const MemoryRecordSchema = z.object({ id: z.string().min(1), workspaceId: z.string().min(1), scope: MemoryScopeSchema, scopeId: z.string().min(1).max(256), title: z.string().min(1).max(256), body: z.string().min(1).max(65536), sourceSessionId: z.string().nullable().optional(), sourceArtifactId: z.string().nullable().optional(), revision: z.number().int().positive(), createdAt: z.string(), updatedAt: z.string(), promotedAt: z.string().nullable().optional(), citations: z.array(MemoryCitationSchema).max(128).default([]) });
export const MemorySearchHitSchema = z.object({ record: MemoryRecordSchema, snippet: z.string(), rank: z.number() });
export type MemoryRecord = z.infer<typeof MemoryRecordSchema>;
export type MemorySearchHit = z.infer<typeof MemorySearchHitSchema>;
export const WorkspaceMemoryCreateRequestSchema = z.object({ type: z.literal("workspace.memory.create.request"), requestId: z.string(), record: MemoryRecordSchema });
export const WorkspaceMemoryCreateResponseSchema = z.object({ type: z.literal("workspace.memory.create.response"), payload: z.object({ requestId: z.string(), record: MemoryRecordSchema }) });
export const WorkspaceMemorySearchRequestSchema = z.object({ type: z.literal("workspace.memory.search.request"), requestId: z.string(), workspaceId: z.string().min(1), query: z.string().min(1).max(512), limit: z.number().int().positive().max(100).optional() });
export const WorkspaceMemorySearchResponseSchema = z.object({ type: z.literal("workspace.memory.search.response"), payload: z.object({ requestId: z.string(), workspaceId: z.string(), hits: z.array(MemorySearchHitSchema) }) });
export const WorkspaceMemoryPromoteRequestSchema = z.object({ type: z.literal("workspace.memory.promote.request"), requestId: z.string(), memoryId: z.string().min(1) });
export const WorkspaceMemoryPromoteResponseSchema = z.object({ type: z.literal("workspace.memory.promote.response"), payload: z.object({ requestId: z.string(), record: MemoryRecordSchema }) });
export const WorkspaceMemoryDeleteRequestSchema = z.object({ type: z.literal("workspace.memory.delete.request"), requestId: z.string(), memoryId: z.string().min(1), expectedRevision: z.number().int().positive() });
export const WorkspaceMemoryDeleteResponseSchema = z.object({ type: z.literal("workspace.memory.delete.response"), payload: z.object({ requestId: z.string(), memoryId: z.string(), deleted: z.boolean() }) });
export const WorkspaceMemoryCompactRequestSchema = z.object({ type: z.literal("workspace.memory.compact.request"), requestId: z.string(), record: MemoryRecordSchema, expectedRevision: z.number().int().positive() });
export const WorkspaceMemoryCompactResponseSchema = z.object({ type: z.literal("workspace.memory.compact.response"), payload: z.object({ requestId: z.string(), record: MemoryRecordSchema }) });

const MemoryRequestIdSchema = z.string().min(1).max(256);
const MemoryWorkspaceIdSchema = z.string().min(1).max(256);
const MemoryRetentionDateSchema = z.iso.date();
const MemoryPreviewTokenSchema = z.string().min(1).max(64);

// Paired search returns excerpts. Admin export uses a separate projection with no source metadata.
const sharedScope = { requestId: MemoryRequestIdSchema, workspaceId: MemoryWorkspaceIdSchema };
export const SharedMemoryHitSchema = z.object({
  id: z.string().min(1).max(256), title: z.string().min(1).max(256), excerpt: z.string().max(480),
});
export type SharedMemoryHit = z.infer<typeof SharedMemoryHitSchema>;
export const SharedMemoryAccessRequestSchema = z.object({
  type: z.literal("workspace.memory.shared.access.request"), ...sharedScope,
});
export const SharedMemoryExportGrantSchema = z.object({
  membershipId: z.string().regex(/^[a-zA-Z0-9_-]{1,128}$/),
  revision: z.number().int().positive(),
});
export type SharedMemoryExportGrant = z.infer<typeof SharedMemoryExportGrantSchema>;
export const SharedMemoryAccessResponseSchema = z.object({
  type: z.literal("workspace.memory.shared.access.response"),
  payload: z.object({ ...sharedScope, canSearch: z.boolean(), exportGrant: SharedMemoryExportGrantSchema.optional() }),
});
export const SharedMemorySearchRequestSchema = z.object({
  type: z.literal("workspace.memory.shared.search.request"), ...sharedScope,
  query: z.string().min(1).max(256).refine(text =>
    !!text.trim() && !text.includes("\0") && new TextEncoder().encode(text).length <= 256),
  limit: z.number().int().min(1).max(20).optional(),
});
export const SharedMemorySearchResponseSchema = z.object({
  type: z.literal("workspace.memory.shared.search.response"),
  payload: z.object({ ...sharedScope, hits: z.array(SharedMemoryHitSchema).max(20) }),
});

const SharedMemoryExportRecordSchema = z.object({
  id: z.string().min(1).max(256),
  workspaceId: MemoryWorkspaceIdSchema,
  scope: z.literal("shared"),
  scopeId: MemoryWorkspaceIdSchema,
  title: z.string().min(1).max(256),
  body: z.string().min(1).max(65536),
  revision: z.number().int().positive(),
  createdAt: z.string().min(1),
  updatedAt: z.string().min(1),
  promotedAt: z.string().min(1).refine(value => value.trim().length > 0),
  sourceSessionId: z.never().optional(),
  sourceArtifactId: z.never().optional(),
  citations: z.never().optional(),
});
export type SharedMemoryExportRecord = z.infer<typeof SharedMemoryExportRecordSchema>;

export const SharedMemoryExportRequestSchema = z.object({
  type: z.literal("workspace.memory.shared.export.request"),
  ...sharedScope,
  scope: z.never().optional(),
  exportGrant: SharedMemoryExportGrantSchema,
});
export const SharedMemoryExportResponseSchema = z.object({
  type: z.literal("workspace.memory.shared.export.response"),
  payload: z.object({
    ...sharedScope,
    exportGrant: SharedMemoryExportGrantSchema,
    scope: z.literal("shared"),
    records: z.array(SharedMemoryExportRecordSchema).max(256),
  }).refine(({ workspaceId, records }) =>
    new Set(records.map(record => record.id)).size === records.length &&
    records.every(record => record.workspaceId === workspaceId && record.scopeId === workspaceId) &&
    new TextEncoder().encode(JSON.stringify(records)).length <= 48 * 1024),
});

export const MemoryExportScopeSchema = z.enum(["local", "shared"]);
export type MemoryExportScope = z.infer<typeof MemoryExportScopeSchema>;
const MemoryRetentionEntrySchema = z.object({
  id: z.string(),
  title: z.string(),
  revision: z.number().int().positive(),
  updatedAt: z.string(),
});

export const WorkspaceMemoryAccessRequestSchema = z.object({
  type: z.literal("workspace.memory.access.request"),
  requestId: MemoryRequestIdSchema,
  workspaceId: MemoryWorkspaceIdSchema,
});
export const WorkspaceMemoryAccessResponseSchema = z.object({
  type: z.literal("workspace.memory.access.response"),
  payload: z.object({
    requestId: MemoryRequestIdSchema,
    workspaceId: MemoryWorkspaceIdSchema,
    canSearch: z.boolean(),
    canCreateLocal: z.boolean(),
    canExportLocal: z.boolean(),
    canExportShared: z.boolean(),
    canRetainLocal: z.boolean(),
    canPromote: z.boolean(),
    canCompact: z.boolean(),
    canDelete: z.boolean(),
  }),
});
export type MemoryAccess = z.infer<typeof WorkspaceMemoryAccessResponseSchema>["payload"];

export const WorkspaceMemoryExportRequestSchema = z.object({
  type: z.literal("workspace.memory.export.request"),
  requestId: MemoryRequestIdSchema,
  workspaceId: MemoryWorkspaceIdSchema,
  scope: MemoryExportScopeSchema,
});
export const WorkspaceMemoryExportResponseSchema = z.object({
  type: z.literal("workspace.memory.export.response"),
  payload: z.object({
    requestId: MemoryRequestIdSchema,
    workspaceId: MemoryWorkspaceIdSchema,
    scope: MemoryExportScopeSchema,
    records: z.array(MemoryRecordSchema).max(500),
  }),
});
export const WorkspaceMemoryRetentionPreviewRequestSchema = z.object({
  type: z.literal("workspace.memory.retention.preview.request"),
  requestId: MemoryRequestIdSchema,
  workspaceId: MemoryWorkspaceIdSchema,
  before: MemoryRetentionDateSchema,
});
export const WorkspaceMemoryRetentionPreviewResponseSchema = z.object({
  type: z.literal("workspace.memory.retention.preview.response"),
  payload: z.object({
    requestId: MemoryRequestIdSchema,
    workspaceId: MemoryWorkspaceIdSchema,
    before: MemoryRetentionDateSchema,
    entries: z.array(MemoryRetentionEntrySchema).max(50),
    hasMore: z.boolean(),
    previewToken: MemoryPreviewTokenSchema.nullable(),
  }),
});
export type MemoryRetentionPreview = z.infer<typeof WorkspaceMemoryRetentionPreviewResponseSchema>["payload"];
export const WorkspaceMemoryRetentionApplyRequestSchema = z.object({
  type: z.literal("workspace.memory.retention.apply.request"),
  requestId: MemoryRequestIdSchema,
  workspaceId: MemoryWorkspaceIdSchema,
  previewToken: MemoryPreviewTokenSchema,
});
export const WorkspaceMemoryRetentionApplyResponseSchema = z.object({
  type: z.literal("workspace.memory.retention.apply.response"),
  payload: z.object({
    requestId: MemoryRequestIdSchema,
    workspaceId: MemoryWorkspaceIdSchema,
    deleted: z.number().int().min(1).max(50),
  }),
});
