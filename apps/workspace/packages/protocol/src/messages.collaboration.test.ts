import { describe, expect, it } from "vitest";
import {
  SessionInboundMessageSchema,
  SessionOutboundMessageSchema,
  CollaborationRoleSchema,
} from "./messages.js";

describe("workspace collaboration wire contracts", () => {
  it("round-trips a collaboration snapshot request and response", () => {
    const request = {
      type: "workspace.collaboration.snapshot.request" as const,
      requestId: "req-1",
      workspaceId: "wks_1234567890abcdef",
    };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    const response = {
      type: "workspace.collaboration.snapshot.response" as const,
      payload: {
        requestId: "req-1",
        workspaceId: request.workspaceId,
        revision: 2,
        memberships: [],
        presence: [],
      },
    };
    expect(SessionOutboundMessageSchema.parse(response)).toEqual(response);
  });

  it("rejects an action without an idempotency key", () => {
    const result = SessionInboundMessageSchema.safeParse({
      type: "workspace.collaboration.action.request",
      requestId: "req-2",
      workspaceId: "workspace",
      agentId: "agent",
      action: "queue_prompt",
      payload: {},
    });
    expect(result.success).toBe(false);
  });

  it("keeps the role vocabulary explicit", () => {
    expect(CollaborationRoleSchema.safeParse("editor").success).toBe(true);
    expect(CollaborationRoleSchema.safeParse("owner").success).toBe(false);
  });

  it("validates anchored comments and their response", () => {
    const request = {
      type: "workspace.collaboration.comment.create.request" as const,
      requestId: "req-comment",
      workspaceId: "workspace",
      body: "Please check this diff",
      anchorKind: "diff" as const,
      anchorId: "src/lib.rs:42",
    };
    expect(SessionInboundMessageSchema.parse(request)).toEqual(request);
    const response = {
      type: "workspace.collaboration.comment.create.response" as const,
      payload: {
        requestId: request.requestId,
        comment: {
          id: "comment-1",
          workspaceId: request.workspaceId,
          authorId: "mira",
          body: request.body,
          anchorKind: request.anchorKind,
          anchorId: request.anchorId,
          createdAt: "2026-12-28T00:00:00Z",
          updatedAt: "2026-12-28T00:00:00Z",
          deleted: false,
        },
      },
    };
    expect(SessionOutboundMessageSchema.parse(response)).toEqual(response);
  });
});
