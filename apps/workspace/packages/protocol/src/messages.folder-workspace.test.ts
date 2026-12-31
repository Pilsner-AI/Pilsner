import { expect, test } from "vitest";
import { FolderWorkspaceRequestSchema, WSOutboundMessageSchema } from "./messages.js";
import { validateWSOutboundMessage } from "./validation/ws-outbound.js";

test("folder creation requires a durable receipt", () => {
  const valid = { type: "workspace.folder.request", requestId: "request-1",
    operation: { kind: "create", cwd: "/fixture/folder", key: "a2470dd0-f7aa-4069-afd8-7c93e7097d70" } };
  expect(FolderWorkspaceRequestSchema.parse(valid)).toEqual(valid);
  expect(FolderWorkspaceRequestSchema.safeParse({ ...valid, operation: { kind: "create", cwd: "/fixture" } }).success).toBe(false);
});

test("the compiled decoder recognizes and validates the bounded folder reply", () => {
  const message = { type: "workspace.folder.response", payload: { requestId: "request-1",
    result: { kind: "files", workspaceId: "ws_1", path: ".", entries: [{ name: "README.md", kind: "file" }], truncated: false } } };
  const frame = { type: "session", message };
  expect(WSOutboundMessageSchema.parse(frame)).toEqual(frame);
  expect(validateWSOutboundMessage(frame)).toEqual({ success: true, data: frame, skipped: [] });
  const invalid = { ...frame, message: { ...message, payload: { ...message.payload,
    result: { ...message.payload.result, entries: [{ name: 42, kind: "file" }] } } } };
  expect(validateWSOutboundMessage(invalid).success).toBe(false);
});
