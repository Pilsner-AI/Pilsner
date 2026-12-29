import type { CollaborationRole, CollaborationPresence } from "@getpaseo/protocol/messages";

export type CollaborationCapability =
  | "view"
  | "comment"
  | "edit"
  | "manage_members"
  | "run_agent";

export function canUseCollaborationCapability(
  role: CollaborationRole,
  capability: CollaborationCapability,
): boolean {
  if (capability === "view") return true;
  if (capability === "comment") return ["participant", "editor", "admin"].includes(role);
  if (capability === "edit") return ["editor", "admin"].includes(role);
  if (capability === "manage_members") return role === "admin";
  return ["editor", "admin", "agent"].includes(role);
}

export function activeCollaborationPresence(
  leases: readonly CollaborationPresence[],
  nowMs: number,
): CollaborationPresence[] {
  return leases
    .filter((lease) => lease.expiresAtMs > nowMs)
    .slice()
    .sort((left, right) => {
      if (left.workspaceId !== right.workspaceId) {
        return left.workspaceId.localeCompare(right.workspaceId);
      }
      return left.subjectId.localeCompare(right.subjectId);
    });
}

export function mergeCollaborationPresence(
  current: readonly CollaborationPresence[],
  update: CollaborationPresence,
): CollaborationPresence[] {
  const next = current.filter(
    (lease) =>
      !(lease.workspaceId === update.workspaceId && lease.subjectId === update.subjectId),
  );
  next.push(update);
  return next;
}
