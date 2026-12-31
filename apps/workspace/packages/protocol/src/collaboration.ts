import { z } from "zod";

export const CollaborationRoleSchema = z.enum([
  "viewer",
  "participant",
  "editor",
  "admin",
  "agent",
]);
export type CollaborationRole = z.infer<typeof CollaborationRoleSchema>;

export const CollaborationSubjectKindSchema = z.enum(["person", "agent", "device"]);
export const CollaborationMembershipSchema = z.object({
  id: z.string().min(1),
  workspaceId: z.string().min(1),
  subjectId: z.string().min(1),
  subjectKind: CollaborationSubjectKindSchema,
  role: CollaborationRoleSchema,
  revision: z.number().int().positive(),
  createdAt: z.string(),
  updatedAt: z.string(),
  expiresAt: z.string().nullable().optional(),
  revoked: z.boolean().default(false),
});
export type CollaborationMembership = z.infer<typeof CollaborationMembershipSchema>;

const PairedWorkspaceRoleSchema = z.enum(["editor", "admin"]);
export type PairedWorkspaceRole = z.infer<typeof PairedWorkspaceRoleSchema>;
const PairedWorkspaceDeviceSchema = z.object({
  id: z.string().min(1),
  name: z.string(),
  grantedAt: z.number().int().nonnegative(),
  active: z.boolean(),
  membership: CollaborationMembershipSchema.nullable(),
});
export type PairedWorkspaceDevice = z.infer<typeof PairedWorkspaceDeviceSchema>;
export const WorkspacePairedDevicesListRequestSchema = z.object({
  type: z.literal("workspace.collaboration.paired_devices.list.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
});
const WorkspacePairedDevicesListPayloadSchema = z.object({
  requestId: z.string(),
  workspaceId: z.string(),
  workspaceName: z.string(),
  workspaceDirectory: z.string(),
  devices: z.array(PairedWorkspaceDeviceSchema),
});
export type WorkspacePairedDevices = z.infer<typeof WorkspacePairedDevicesListPayloadSchema>;
export const WorkspacePairedDevicesListResponseSchema = z.object({
  type: z.literal("workspace.collaboration.paired_devices.list.response"),
  payload: WorkspacePairedDevicesListPayloadSchema,
});
const PairedWorkspaceSelectionSchema = z.object({
  deviceId: z.string().min(1),
  deviceName: z.string(),
  grantedAt: z.number().int().nonnegative(),
  workspaceName: z.string(),
  workspaceDirectory: z.string(),
  expectedMembershipId: z.string().min(1).nullable(),
  expectedRole: CollaborationRoleSchema.nullable(),
  expectedRevision: z.number().int().positive().nullable(),
  active: z.boolean(),
  role: PairedWorkspaceRoleSchema.nullable(),
});
export type PairedWorkspaceSelection = z.infer<typeof PairedWorkspaceSelectionSchema>;
export const WorkspacePairedDevicesChangeRequestSchema = z.object({
  type: z.literal("workspace.collaboration.paired_devices.change.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  selection: PairedWorkspaceSelectionSchema,
});
export const WorkspacePairedDevicesChangeResponseSchema = z.object({
  type: z.literal("workspace.collaboration.paired_devices.change.response"),
  payload: z.object({
    requestId: z.string(),
    membership: CollaborationMembershipSchema,
  }),
});

export const CollaborationPresenceSchema = z.object({
  subjectId: z.string().min(1),
  workspaceId: z.string().min(1),
  role: CollaborationRoleSchema,
  lastSeenMs: z.number().int().nonnegative(),
  expiresAtMs: z.number().int().positive(),
  focusedAgentId: z.string().nullable().optional(),
});
export type CollaborationPresence = z.infer<typeof CollaborationPresenceSchema>;

export const WorkspaceCollaborationSnapshotRequestSchema = z.object({
  type: z.literal("workspace.collaboration.snapshot.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
});
export const WorkspaceCollaborationSnapshotResponseSchema = z.object({
  type: z.literal("workspace.collaboration.snapshot.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    revision: z.number().int().nonnegative(),
    memberships: z.array(CollaborationMembershipSchema),
    presence: z.array(CollaborationPresenceSchema),
  }),
});

export const WorkspaceCollaborationSubscribeRequestSchema = z.object({
  type: z.literal("workspace.collaboration.subscribe.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  subscriptionId: z.string().min(1),
  afterRevision: z.number().int().nonnegative().optional(),
});
export const WorkspaceCollaborationChangedSchema = z.object({
  type: z.literal("workspace.collaboration.changed"),
  payload: z.object({
    subscriptionId: z.string(),
    workspaceId: z.string(),
    revision: z.number().int().positive(),
    kind: z.enum(["membership", "presence", "comment", "action"]),
    data: z.unknown(),
  }),
});

export const WorkspaceCollaborationInviteCreateRequestSchema = z.object({
  type: z.literal("workspace.collaboration.invite.create.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  role: CollaborationRoleSchema,
  expiresAt: z.string().optional(),
});
export const WorkspaceCollaborationInviteCreateResponseSchema = z.object({
  type: z.literal("workspace.collaboration.invite.create.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    inviteId: z.string(),
    invitation: z.string(),
    role: CollaborationRoleSchema,
    expiresAt: z.string(),
  }),
});
export const WorkspaceCollaborationInviteAcceptRequestSchema = z.object({
  type: z.literal("workspace.collaboration.invite.accept.request"),
  requestId: z.string(),
  invitation: z.string().min(1),
  subjectId: z.string().min(1),
  subjectKind: CollaborationSubjectKindSchema,
});
export const WorkspaceCollaborationInviteAcceptResponseSchema = z.object({
  type: z.literal("workspace.collaboration.invite.accept.response"),
  payload: z.object({ requestId: z.string(), membership: CollaborationMembershipSchema }),
});

export const WorkspaceCollaborationMembershipUpdateRequestSchema = z.object({
  type: z.literal("workspace.collaboration.membership.update.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  subjectId: z.string().min(1),
  role: CollaborationRoleSchema,
  expectedRevision: z.number().int().positive(),
});
export const WorkspaceCollaborationMembershipRevokeRequestSchema = z.object({
  type: z.literal("workspace.collaboration.membership.revoke.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  subjectId: z.string().min(1),
  expectedRevision: z.number().int().positive(),
});
export const WorkspaceCollaborationMembershipResponseSchema = z.object({
  type: z.literal("workspace.collaboration.membership.response"),
  payload: z.object({ requestId: z.string(), membership: CollaborationMembershipSchema }),
});

export const WorkspaceCollaborationPresenceUpdateRequestSchema = z.object({
  type: z.literal("workspace.collaboration.presence.update.request"),
  requestId: z.string(),
  lease: CollaborationPresenceSchema,
});
export const WorkspaceCollaborationPresenceUpdateResponseSchema = z.object({
  type: z.literal("workspace.collaboration.presence.update.response"),
  payload: z.object({ requestId: z.string(), accepted: z.boolean() }),
});

export const WorkspaceCollaborationActionRequestSchema = z.object({
  type: z.literal("workspace.collaboration.action.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  agentId: z.string().min(1),
  action: z.enum(["queue_prompt", "steer", "terminal", "git"]),
  idempotencyKey: z.string().min(1).max(256),
  payload: z.record(z.string(), z.unknown()),
});
export const WorkspaceCollaborationActionResponseSchema = z.object({
  type: z.literal("workspace.collaboration.action.response"),
  payload: z.object({
    requestId: z.string(),
    idempotencyKey: z.string(),
    status: z.enum(["accepted", "rejected", "unknown"]),
    receiptId: z.string().optional(),
  }),
});

export const CollaborationCommentSchema = z.object({
  id: z.string().min(1),
  workspaceId: z.string().min(1),
  authorId: z.string().min(1),
  body: z.string().min(1).max(16_384),
  anchorKind: z.enum(["timeline", "diff", "file", "terminal"]),
  anchorId: z.string().min(1),
  createdAt: z.string(),
  updatedAt: z.string(),
  deleted: z.boolean().default(false),
});
export type CollaborationComment = z.infer<typeof CollaborationCommentSchema>;

export const WorkspaceCollaborationCommentCreateRequestSchema = z.object({
  type: z.literal("workspace.collaboration.comment.create.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
  body: z.string().min(1).max(16_384),
  anchorKind: z.enum(["timeline", "diff", "file", "terminal"]),
  anchorId: z.string().min(1),
});
export const WorkspaceCollaborationCommentCreateResponseSchema = z.object({
  type: z.literal("workspace.collaboration.comment.create.response"),
  payload: z.object({ requestId: z.string(), comment: CollaborationCommentSchema }),
});
export const WorkspaceCollaborationCommentsListRequestSchema = z.object({
  type: z.literal("workspace.collaboration.comments.list.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1),
});
export const WorkspaceCollaborationCommentsListResponseSchema = z.object({
  type: z.literal("workspace.collaboration.comments.list.response"),
  payload: z.object({ requestId: z.string(), comments: z.array(CollaborationCommentSchema) }),
});
