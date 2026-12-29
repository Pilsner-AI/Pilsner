import { describe, expect, it } from "vitest";
import {
  activeCollaborationPresence,
  canUseCollaborationCapability,
  mergeCollaborationPresence,
} from "./model";

const lease = (subjectId: string, expiresAtMs: number) => ({
  subjectId,
  workspaceId: "workspace",
  role: "viewer" as const,
  lastSeenMs: 10,
  expiresAtMs,
});

describe("collaboration model", () => {
  it("keeps role capabilities explicit", () => {
    expect(canUseCollaborationCapability("viewer", "view")).toBe(true);
    expect(canUseCollaborationCapability("viewer", "comment")).toBe(false);
    expect(canUseCollaborationCapability("participant", "comment")).toBe(true);
    expect(canUseCollaborationCapability("editor", "edit")).toBe(true);
    expect(canUseCollaborationCapability("agent", "run_agent")).toBe(true);
    expect(canUseCollaborationCapability("agent", "manage_members")).toBe(false);
  });

  it("drops expired presence and sorts active subjects", () => {
    expect(activeCollaborationPresence([lease("z", 100), lease("a", 300)], 100)).toEqual([
      lease("a", 300),
    ]);
  });

  it("replaces one subject's lease without duplicating the row", () => {
    const current = [lease("a", 100), lease("b", 100)];
    const updated = mergeCollaborationPresence(current, lease("a", 400));
    expect(updated).toHaveLength(2);
    expect(updated.find((item) => item.subjectId === "a")?.expiresAtMs).toBe(400);
  });
});
