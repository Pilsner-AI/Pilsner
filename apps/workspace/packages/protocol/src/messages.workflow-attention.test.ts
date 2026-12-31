import { expect, it } from "vitest";
import { parseServerInfoStatusPayload, SessionInboundMessageSchema } from "./messages.js";
import { validateWSOutboundMessage } from "./validation/ws-outbound.js";

const inspect = (items: unknown[]) => validateWSOutboundMessage({
  type: "session",
  message: { type: "workspace.workflow.attention.response", payload: {
    requestId: "q", serverId: "host", items, hasMore: false,
  } },
});

it("negotiates bounded workflow review summaries without requiring the capability on older hosts", () => {
  const status = { status: "server_info", serverId: "host" };
  expect(parseServerInfoStatusPayload(status)?.workflowAttention).toBeUndefined();
  expect(parseServerInfoStatusPayload({ ...status, workflowAttention: 1 })?.workflowAttention).toBe(1);
  expect(SessionInboundMessageSchema.safeParse({
    type: "workspace.workflow.attention.request", requestId: "q",
  }).success).toBe(true);
  const rows = ["experimentReview", "swarmApproval", "swarmEvidence"].map(kind => ({
    kind, title: "Check", count: 1, subjectId: "subject", runId: "run", workspaceId: "workspace",
    since: "2026-12-30T12:00:00Z",
  }));
  expect(inspect(rows)).toMatchObject({ success: true, data: { message: { payload: { items: rows } } } });
  expect(inspect([{ ...rows[0], count: 0 }]).success).toBe(false);
  expect(inspect([{ ...rows[0], runId: "" }]).success).toBe(false);
  expect(inspect(Array(101).fill(rows[0])).success).toBe(false);
});
