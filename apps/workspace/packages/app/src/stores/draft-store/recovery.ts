import { z } from "zod";
import type { StorageValue } from "zustand/middleware";

const envelope = z.object({ state: z.record(z.string(), z.unknown()), version: z.number().int().nonnegative().optional() });
const dictionary = z.record(z.string(), z.unknown());

/** Keep independent draft records when a sibling or the modal draft is invalid. */
export function recoverDraftEnvelope<T>(
  decoded: unknown,
  record: z.ZodType<T>,
): StorageValue<{ drafts: Record<string, T>; createModalDraft: T | null }> | null {
  const parsed = envelope.safeParse(decoded);
  if (!parsed.success) return null;
  const { state, version } = parsed.data;
  const candidates = dictionary.safeParse(state.drafts);
  const drafts = Object.fromEntries(
    Object.entries(candidates.success ? candidates.data : {}).flatMap(([key, value]) => {
      const result = record.safeParse(value);
      return result.success ? [[key, result.data] as const] : [];
    }),
  );
  const modal = record.safeParse(state.createModalDraft);
  return {
    version,
    state: { drafts, createModalDraft: modal.success ? modal.data : null },
  };
}
