import { describe, expect, test } from "vitest";
import {
  FileSubscribeRequestSchema,
  FileSubscribeResponseSchema,
  FileUnsubscribeRequestSchema,
  FileUpdateSchema,
  FileWriteRequestSchema,
  FileWriteResponseSchema,
  ServerInfoStatusPayloadSchema,
  WSOutboundMessageSchema,
  WorkspaceEditorActionRequestSchema,
} from "./messages.js";
import { validateWSOutboundMessage } from "./validation/ws-outbound.js";

describe("workspace file editing messages", () => {
  test.each(["unavailable", "denied", "invalidFile", "busy", "timedOut", "failed"])(
    "delivers %s editor outcomes through the compiled client validator",
    (status) => {
      const frame = {
        type: "session",
        message: {
          type: "workspace.editor.action.response",
          payload: {
            workspaceId: "ws_1",
            requestId: "debug-1",
            path: "example.elf",
            action: { kind: "debugNative", revision: "sha256:" + "a".repeat(64) },
            result: { status },
          },
        },
      };
      expect(WSOutboundMessageSchema.parse(frame)).toEqual(frame);
      expect(validateWSOutboundMessage(frame)).toEqual({ success: true, data: frame, skipped: [] });
    },
  );

  test("accepts both generations of native stops and rejects partial or malformed register dumps", () => {
    const frame = (registers?: unknown, locations?: unknown) => ({
      type: "session", message: {
        type: "workspace.editor.action.response",
        payload: {
          workspaceId: "ws_1", requestId: "step-1", path: "sample.elf",
          action: { kind: "debugNative", revision: "sha256:" + "a".repeat(64) },
          result: {
            status: "debugged", entry: "0x400000", stepped: "0x400001",
            output: "", exit: { kind: "exited", code: 42 },
            ...(registers === undefined ? {} : { registers }),
            ...(locations === undefined ? {} : { locations }),
          },
        },
      },
    });
    const registers = "rax rbx rcx rdx rsi rdi rbp rsp r8 r9 r10 r11 r12 r13 r14 r15 rip".split(" ")
      .map(name => ({ name, entry: "0x0000000000400000", stepped: "0x0000000000400001" }));
    const entry = { path: "src/main.rs", line: 11 };
    for (const value of [frame(), frame(registers), frame(undefined, { entry }),
      frame(registers, { entry, stepped: { ...entry, line: 14 } })]) {
      expect(WSOutboundMessageSchema.parse(value)).toEqual(value);
      expect(validateWSOutboundMessage(value)).toEqual({ success: true, data: value, skipped: [] });
    }
    for (const invalid of [{ ...entry, line: 0 }, { ...entry, line: 0x100000000 },
      ...["../main.rs", "/src/main.rs", "dir/../bad.rs", "./main.rs", "src//other.rs", "C:\\main.rs",
        "src/\n.rs", "src/main.c"].map(path => ({ path, line: 1 }))]) {
      const value = frame(registers, { stepped: invalid });
      expect(WSOutboundMessageSchema.safeParse(value).success).toBe(false);
      expect(validateWSOutboundMessage(value).success).toBe(false);
    }
    for (const invalid of [registers.slice(1), [...registers.slice(1), { ...registers[0], name: "unknown" }],
      [...registers.slice(1), { ...registers[0], stepped: "0xff" }]]) {
      expect(WSOutboundMessageSchema.safeParse(frame(invalid)).success).toBe(false);
      expect(validateWSOutboundMessage(frame(invalid)).success).toBe(false);
    }
  });

  test("keeps the capability optional for older server info payloads", () => {
    expect(
      ServerInfoStatusPayloadSchema.parse({
        status: "server_info",
        serverId: "server-1",
        features: {},
      }).features?.workspaceFileEditing,
    ).toBeUndefined();
  });

  test("validates a revision-bound breakpoint through both wire codecs", () => {
    const action = {
      kind: "debugNativeBreakpoint", revision: "sha256:" + "a".repeat(64),
      source: { path: "src/main.rs", line: 15 },
    };
    const fields = { requestId: "debug-1", workspaceId: "ws_1", path: "example.elf" };
    const response = (checkedAction: unknown, step = "breakpointHit") => ({
      type: "session", message: { type: "workspace.editor.action.response", payload: {
        ...fields, action: checkedAction, result: {
          status: "debugged", entry: "0x400000", stepped: "0x400009", output: "", step,
          locations: { stepped: action.source }, exit: { kind: "exited", code: 42 },
        },
      } },
    });
    for (const step of ["breakpointHit", "breakpointLimit", "breakpointExited",
      "breakpointInterrupted", "breakpointUnmapped"]) {
      const frame = response(action, step);
      expect(WSOutboundMessageSchema.parse(frame)).toEqual(frame);
      expect(validateWSOutboundMessage(frame)).toEqual({ success: true, data: frame, skipped: [] });
    }
    for (const bad of [{ ...action, revision: "" },
      { ...action, source: { ...action.source, path: "../main.rs" } },
      { ...action, source: { ...action.source, line: 0 } }]) {
      expect(WorkspaceEditorActionRequestSchema.safeParse({
        type: "workspace.editor.action.request", ...fields, action: bad,
      }).success).toBe(false);
      expect(WSOutboundMessageSchema.safeParse(response(bad)).success).toBe(false);
      expect(validateWSOutboundMessage(response(bad)).success).toBe(false);
    }
  });

  test("parses subscribe, unsubscribe, and version update messages", () => {
    expect(
      FileSubscribeRequestSchema.parse({
        type: "fs.file.subscribe.request",
        cwd: "/workspace",
        path: "file.ts",
        subscriptionId: "subscription-1",
        requestId: "request-1",
      }).subscriptionId,
    ).toBe("subscription-1");
    expect(
      FileSubscribeResponseSchema.parse({
        type: "fs.file.subscribe.response",
        payload: {
          subscriptionId: "subscription-1",
          initial: {
            status: "ready",
            cwd: "/workspace",
            path: "file.ts",
            size: 12,
            modifiedAt: "2026-07-18T00:00:00.000Z",
          },
          requestId: "request-1",
        },
      }).payload.initial.status,
    ).toBe("ready");
    expect(
      FileUnsubscribeRequestSchema.parse({
        type: "fs.file.unsubscribe.request",
        subscriptionId: "subscription-1",
        requestId: "request-2",
      }).subscriptionId,
    ).toBe("subscription-1");
    expect(
      FileUpdateSchema.parse({
        type: "fs.file.update",
        payload: {
          subscriptionId: "subscription-1",
          version: { status: "missing", cwd: "/workspace", path: "file.ts" },
        },
      }).payload.version.status,
    ).toBe("missing");
  });

  test("parses optimistic write requests and conflict responses", () => {
    expect(
      FileWriteRequestSchema.parse({
        type: "fs.file.write.request",
        cwd: "/workspace",
        path: "file.ts",
        content: "const value = 1;\n",
        expectedModifiedAt: "2026-07-18T00:00:00.000Z",
        requestId: "request-1",
      }).content,
    ).toBe("const value = 1;\n");
    expect(
      FileWriteResponseSchema.parse({
        type: "fs.file.write.response",
        payload: {
          result: {
            status: "conflict",
            version: {
              status: "ready",
              cwd: "/workspace",
              path: "file.ts",
              size: 20,
              modifiedAt: "2026-07-18T00:00:01.000Z",
            },
          },
          requestId: "request-1",
        },
      }).payload.result.status,
    ).toBe("conflict");
  });
});
