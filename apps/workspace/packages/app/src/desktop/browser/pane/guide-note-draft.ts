import { buildDraftStoreKey, generateDraftId } from "@/stores/draft-keys";
import { useDraftStore } from "@/stores/draft-store";

export const GUIDE_NOTE_LIMIT = 2_000;

export function createGuideNoteDraft(serverId: string, note: string) {
  const text = note.trim();
  if (!serverId.trim() || !text || text.length > GUIDE_NOTE_LIMIT) return null;

  const draftId = generateDraftId();
  const draftKey = buildDraftStoreKey({ serverId, agentId: "", draftId });
  useDraftStore.getState().replaceDraftText({ draftKey, text });
  return { kind: "draft", draftId } as const;
}
