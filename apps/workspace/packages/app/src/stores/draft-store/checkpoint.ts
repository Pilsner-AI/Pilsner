import { z } from "zod";
import type { PersistStorage, StateStorage } from "zustand/middleware";
import { migratePersistedState, PersistedDraftRecordSchema } from "./migration";
import { recoverDraftEnvelope } from "./recovery";
import {
  DRAFT_STORE_VERSION,
  DraftRecordSchema,
  DraftStoreStateSchema,
  mergeDraftStoreStates,
  type DraftStoreState,
} from "./state";

export const DRAFT_STORE_STORAGE_KEY = "paseo-drafts";
export const DRAFT_RECOVERY_STORAGE_KEY = "paseo-drafts-recovery";

const recoverableRecord = z.union([
  // A damaged payload does not invalidate a readable finalization stamp.
  z.object({
    lifecycle: z.enum(["sent", "abandoned"]),
    updatedAt: z.number(),
    version: z.number().int().positive(),
  }).transform(stamp => ({ ...stamp, input: { text: "", attachments: [] } })),
  DraftRecordSchema,
]);

function decode(raw: string | null): unknown {
  try {
    return raw === null ? null : JSON.parse(raw);
  } catch {
    return null;
  }
}

export function parseCurrentDraftCheckpoint(value: unknown): DraftStoreState | null {
  const decoded = recoverDraftEnvelope(value, recoverableRecord);
  return decoded?.version === DRAFT_STORE_VERSION ? decoded.state : null;
}

function combine(
  primary: DraftStoreState | null,
  recovery: DraftStoreState | null,
): DraftStoreState | null {
  return primary && recovery ? mergeDraftStoreStates(primary, recovery) : primary ?? recovery;
}

function encode(state: DraftStoreState): string {
  return JSON.stringify({ state, version: DRAFT_STORE_VERSION });
}

type Lock = (operation: () => Promise<void>) => Promise<void>;
type Migration = Parameters<typeof migratePersistedState>[1]["migrateLegacyImages"];

export function createDraftCheckpoint(
  backing: StateStorage,
  options: { lock?: Lock; migrateLegacyImages: Migration; repair: () => void },
): PersistStorage<DraftStoreState> {
  let readers = 0;
  const exclusive = options.lock ?? ((operation) => operation());
  const read = async (key: string) => backing.getItem(key);
  const readPair = () => Promise.all([
    read(DRAFT_STORE_STORAGE_KEY),
    read(DRAFT_RECOVERY_STORAGE_KEY),
  ]);
  return {
    async getItem() {
      readers++;
      try {
        const [primaryRead, recoveryRead] = await Promise.allSettled([
          read(DRAFT_STORE_STORAGE_KEY), read(DRAFT_RECOVERY_STORAGE_KEY),
        ]);
        if (primaryRead.status === "rejected" && recoveryRead.status === "rejected") {
          throw primaryRead.reason;
        }
        const primary = primaryRead.status === "fulfilled" ? primaryRead.value : null;
        const recovery = recoveryRead.status === "fulfilled" ? recoveryRead.value : null;
        const primaryValue = decode(primary);
        const recoveryValue = decode(recovery);
        let state = combine(parseCurrentDraftCheckpoint(primaryValue), parseCurrentDraftCheckpoint(recoveryValue));
        // The recovery key only contains canonical records. Legacy data from
        // the primary may fill holes, but may not compete with current stamps.
        const legacy = recoverDraftEnvelope(primaryValue, PersistedDraftRecordSchema);
        if (legacy && (legacy.version ?? 0) <= DRAFT_STORE_VERSION) {
          const missing = Object.fromEntries(Object.entries(legacy.state.drafts)
            .filter(([key]) => !state || !Object.hasOwn(state.drafts, key)));
          const modal = state?.createModalDraft ? null : legacy.state.createModalDraft;
          if (Object.keys(missing).length || modal) {
            const migrated = await migratePersistedState({ drafts: missing, createModalDraft: modal }, {
              migrateLegacyImages: options.migrateLegacyImages,
              nowMs: 0,
            });
            state = state ? {
              drafts: { ...migrated.drafts, ...state.drafts },
              createModalDraft: state.createModalDraft ?? migrated.createModalDraft,
            } : migrated;
          }
        }
        if (!state) return null;
        const canonical = encode(state);
        if (primaryRead.status === "fulfilled" && recoveryRead.status === "fulfilled" &&
          (canonical !== primary || canonical !== recovery)) options.repair();
        return { state, version: DRAFT_STORE_VERSION };
      } finally {
        readers--;
      }
    },
    async setItem(_name, value) {
      if (readers) return;
      const valid = DraftStoreStateSchema.safeParse(value.state);
      if (!valid.success || value.version !== DRAFT_STORE_VERSION) return;
      await exclusive(async () => {
        const [primary, recovery] = await readPair();
        const durable = combine(
          parseCurrentDraftCheckpoint(decode(primary)),
          parseCurrentDraftCheckpoint(decode(recovery)),
        );
        const raw = encode(durable ? mergeDraftStoreStates(durable, valid.data) : valid.data);
        if (raw !== recovery) await backing.setItem(DRAFT_RECOVERY_STORAGE_KEY, raw);
        if (raw !== primary) await backing.setItem(DRAFT_STORE_STORAGE_KEY, raw);
      });
    },
    async removeItem() {
      await exclusive(async () => {
        await backing.removeItem(DRAFT_STORE_STORAGE_KEY);
        await backing.removeItem(DRAFT_RECOVERY_STORAGE_KEY);
      });
    },
  };
}
