import { readFileSync } from "node:fs";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { describe, expect, it, vi } from "vitest";
import { applyPersistedDraftStorageUpdate, flushDraftPersistStorage, useDraftStore } from ".";
import { createDraftPersistStorage } from "./persistence";
import { createDraftCheckpoint, DRAFT_RECOVERY_STORAGE_KEY, NEWER_DRAFT_CHECKPOINT_MESSAGE } from "./checkpoint";
import { DRAFT_STORE_VERSION, mergeDraftStoreStates, type DraftRecord, type DraftStoreState } from "./state";
import { bindWorkspaceEngine } from "@/runtime/workspace-engine";

const key = "paseo-drafts";

async function bootFromCheckpoint(raw: string, recovery?: string) {
  await flushDraftPersistStorage();
  useDraftStore.setState({ drafts: {}, createModalDraft: null });
  await flushDraftPersistStorage();
  await AsyncStorage.removeItem(key);
  await AsyncStorage.removeItem(DRAFT_RECOVERY_STORAGE_KEY);
  await AsyncStorage.setItem(key, raw);
  if (recovery) await AsyncStorage.setItem(DRAFT_RECOVERY_STORAGE_KEY, recovery);
  await useDraftStore.persist.rehydrate();
  await flushDraftPersistStorage();
}

describe("draft checkpoint recovery", () => {
  it("restores valid drafts after a restart and never replays finalized text", async () => {
    await bootFromCheckpoint(JSON.stringify({ version: DRAFT_STORE_VERSION, state: { drafts: {} } }));
    const store = useDraftStore.getState();
    store.stageDraftText({ draftKey: "keep", text: "unsent latest keystrokes" });
    store.editDraftText({ draftKey: "send", text: "send me once" });
    store.editDraftText({ draftKey: "discard", text: "discard this" });
    await flushDraftPersistStorage();
    const before = JSON.parse((await AsyncStorage.getItem(key))!);
    before.state.drafts.broken = { input: { text: 17 }, lifecycle: "active" };
    before.state.createModalDraft = { bad: "unreadable" };

    await bootFromCheckpoint(JSON.stringify(before));
    expect(store.getDraftInput("keep")?.text).toBe("unsent latest keystrokes");
    expect(store.getDraftInput("send")?.text).toBe("send me once");
    expect(store.getDraftInput("broken")).toBeUndefined();

    store.stageDraftText({ draftKey: "send", text: "stale staged text" });
    store.clearDraftInput({ draftKey: "send", lifecycle: "sent" });
    store.clearDraftInput({ draftKey: "discard" });
    await flushDraftPersistStorage();
    const after = (await AsyncStorage.getItem(key))!;
    expect(after).not.toContain("send me once");
    expect(after).not.toContain("discard this");

    expect(await AsyncStorage.getItem(DRAFT_RECOVERY_STORAGE_KEY)).toBe(after);
    await bootFromCheckpoint("{broken-json", after);
    for (const lifecycle of ["sent", "abandoned"] as const) {
      const id = lifecycle === "sent" ? "send" : "discard";
      const tombstone = useDraftStore.getState().drafts[id]!;
      expect(tombstone.lifecycle).toBe(lifecycle);
      const stale: DraftRecord = { ...tombstone, lifecycle: "active", input: { text: "stale", attachments: [] } };
      before.state.drafts[id] = stale; // Same clock tick and version from another window.
    }
    expect(applyPersistedDraftStorageUpdate(JSON.stringify(before))).toBe(false);
    expect(applyPersistedDraftStorageUpdate("{broken-json")).toBe(false);
    expect(store.getDraftInput("send")).toBeUndefined();
    expect(store.getDraftInput("discard")).toBeUndefined();
    expect(store.getDraftInput("keep")?.text).toBe("unsent latest keystrokes");
    store.editDraftText({ draftKey: "send", text: "deliberate new draft" });
    expect(store.getDraftInput("send")?.text).toBe("deliberate new draft");
    await flushDraftPersistStorage();
  });

  it("keeps a newer finalization after a failed primary write and a stale peer checkpoint", async () => {
    const values = new Map<string, string>();
    let failing: string | undefined;
    let unreadable: string | undefined;
    const calls: string[] = [];
    const backing = {
      getItem: (name: string) => {
        if (name === unreadable) throw new Error("synthetic unreadable checkpoint");
        return values.get(name) ?? null;
      },
      setItem: (name: string, raw: string) => {
        calls.push(name);
        if (name === failing) throw new Error("synthetic interrupted checkpoint");
        values.set(name, raw);
      },
      removeItem: (name: string) => { values.delete(name); },
    };
    const open = () => createDraftCheckpoint(backing, {
      migrateLegacyImages: async () => [],
      repair: () => {},
    });
    const record = (text: string, version = 1): DraftRecord => ({
      lifecycle: "active", updatedAt: 20, version, input: { text, attachments: [] },
    });
    const save = (storage: ReturnType<typeof open>, state: DraftStoreState) =>
      storage.setItem(key, { state, version: DRAFT_STORE_VERSION });
    const initial = { drafts: { old: record("private sent text"), sibling: record("still unsent") }, createModalDraft: null };
    const old = initial.drafts.old;
    const sent = { ...record("", 2), lifecycle: "sent" as const };
    const primary = open();
    await save(primary, initial);
    expect(calls).toEqual([DRAFT_RECOVERY_STORAGE_KEY, key]);
    const before = values.get(key);
    failing = DRAFT_RECOVERY_STORAGE_KEY;
    await expect(save(primary, { ...initial, drafts: { ...initial.drafts, old: sent } })).rejects.toThrow();
    expect(values.get(key)).toBe(before);
    failing = key;
    await expect(save(primary, { ...initial, drafts: { ...initial.drafts, old: sent } })).rejects.toThrow();
    expect(values.get(key)).toBe(before);
    expect((await open().getItem(key))?.state.drafts.old).toEqual(sent);
    unreadable = key;
    expect((await open().getItem(key))?.state.drafts.old).toEqual(sent);
    unreadable = undefined;

    failing = undefined;
    const staleAuthor = open();
    await save(staleAuthor, { drafts: { old, other: record("another valid sibling") }, createModalDraft: null });
    expect(values.get(key)).toBe(values.get(DRAFT_RECOVERY_STORAGE_KEY));
    expect(values.get(key)).not.toContain("private sent text");
    values.set(key, "{incomplete");
    const restored = (await open().getItem(key))?.state;
    expect(restored?.drafts).toEqual({ old: sent, sibling: initial.drafts.sibling, other: record("another valid sibling") });
  });

  it("uses a readable finalization stamp even if its payload is damaged", async () => {
    const active: DraftRecord = { lifecycle: "active", updatedAt: 10, version: 3, input: { text: "old", attachments: [] } };
    const primary = JSON.stringify({
      version: DRAFT_STORE_VERSION,
      state: { drafts: { same: { lifecycle: "abandoned", updatedAt: 10, version: 3, input: false } }, createModalDraft: null },
    });
    const older = JSON.stringify({ version: DRAFT_STORE_VERSION, state: { drafts: { same: active }, createModalDraft: null } });
    await bootFromCheckpoint(primary, older);
    expect(useDraftStore.getState().getDraftInput("same")).toBeUndefined();
    expect(useDraftStore.getState().drafts.same?.lifecycle).toBe("abandoned");
    expect(await AsyncStorage.getItem(DRAFT_RECOVERY_STORAGE_KEY)).not.toContain('"text":"old"');
  });

  it("migrates a legacy sibling without letting a newer-looking legacy edit replace a finalization", async () => {
    const sent: DraftRecord = { lifecycle: "sent", updatedAt: 10, version: 3, input: { text: "", attachments: [] } };
    const current = JSON.stringify({
      version: DRAFT_STORE_VERSION,
      state: { drafts: { same: sent }, createModalDraft: null },
    });
    const legacy = JSON.stringify({ state: {
      drafts: {
        same: { text: "do not revive", updatedAt: 1000, version: 99 },
        sibling: { text: "retain legacy sibling" },
      },
    } });
    await bootFromCheckpoint(legacy, current);
    expect(useDraftStore.getState().drafts.same).toEqual(sent);
    expect(useDraftStore.getState().getDraftInput("sibling")?.text).toBe("retain legacy sibling");
    expect(await AsyncStorage.getItem(key)).not.toContain("do not revive");
  });

  it.each([key, DRAFT_RECOVERY_STORAGE_KEY])("protects a newer envelope at %s", async (futureKey) => {
    const older = JSON.stringify({
      version: DRAFT_STORE_VERSION,
      state: { drafts: { stale: { lifecycle: "active", updatedAt: 5, version: 1,
        input: { text: "not current", attachments: [] } } }, createModalDraft: null },
    });
    const future = JSON.stringify({ version: DRAFT_STORE_VERSION + 1, unknownShape: "private future data" });
    const values = new Map([[key, older], [DRAFT_RECOVERY_STORAGE_KEY, older]]);
    values.set(futureKey, future);
    const repair = vi.fn();
    const setItem = vi.fn();
    const removeItem = vi.fn();
    const storage = createDraftCheckpoint({
      getItem: name => values.get(name) ?? null, setItem, removeItem,
    }, { migrateLegacyImages: async () => [], repair });
    await expect(storage.getItem(key)).rejects.toThrow(NEWER_DRAFT_CHECKPOINT_MESSAGE);
    await expect(storage.setItem(key, { version: DRAFT_STORE_VERSION, state: {
      drafts: {}, createModalDraft: null,
    } })).rejects.toThrow(NEWER_DRAFT_CHECKPOINT_MESSAGE);
    await expect(storage.removeItem(key)).rejects.toThrow(NEWER_DRAFT_CHECKPOINT_MESSAGE);
    expect(repair).not.toHaveBeenCalled();
    expect(setItem).not.toHaveBeenCalled();
    expect(removeItem).not.toHaveBeenCalled();

    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await bootFromCheckpoint(values.get(key)!, values.get(DRAFT_RECOVERY_STORAGE_KEY));
      expect(useDraftStore.getState().getDraftInput("stale")).toBeUndefined();
      useDraftStore.getState().editDraftText({ draftKey: "pending", text: "kept in memory" });
      await flushDraftPersistStorage();
      expect(useDraftStore.getState().getDraftInput("pending")?.text).toBe("kept in memory");
      expect(applyPersistedDraftStorageUpdate(older)).toBe(false);
      expect(await AsyncStorage.getItem(key)).toBe(values.get(key));
      expect(await AsyncStorage.getItem(DRAFT_RECOVERY_STORAGE_KEY)).toBe(values.get(DRAFT_RECOVERY_STORAGE_KEY));
      expect(String(warning.mock.calls[0]?.[0])).toContain(NEWER_DRAFT_CHECKPOINT_MESSAGE);
      expect(JSON.stringify(warning.mock.calls)).not.toContain("private future data");
    } finally {
      warning.mockRestore();
      await AsyncStorage.removeItem(key);
      await AsyncStorage.removeItem(DRAFT_RECOVERY_STORAGE_KEY);
      await useDraftStore.persist.rehydrate();
    }
  });

  it("does not revive named or modal drafts after an interrupted whole-store clear", async () => {
    const active: DraftRecord = { lifecycle: "active", updatedAt: 10, version: 1, input: { text: "clear me", attachments: [] } };
    const old = JSON.stringify({ version: DRAFT_STORE_VERSION, state: { drafts: { a: active }, createModalDraft: active } });
    const keys = new Map([[key, old], [DRAFT_RECOVERY_STORAGE_KEY, old]]);
    const storage = createDraftCheckpoint({
      getItem: name => keys.get(name) ?? null,
      setItem: (name, value) => {
        if (name === key) throw new Error("stop before primary");
        keys.set(name, value);
      },
      removeItem: name => { keys.delete(name); },
    }, { migrateLegacyImages: async () => [], repair: () => {} });
    await expect(storage.removeItem(key)).rejects.toThrow("stop before primary");
    expect(keys.get(key)).toBe(old);
    expect(keys.get(DRAFT_RECOVERY_STORAGE_KEY)).not.toContain("clear me");
    const recovered = (await storage.getItem(key))!.state;
    expect(recovered.drafts.a).toMatchObject({ lifecycle: "abandoned", input: { text: "" } });
    expect(recovered.createModalDraft).toMatchObject({ lifecycle: "abandoned", input: { text: "" } });
  });

  it("does not let a slow earlier checkpoint overwrite a later removal", async () => {
    let completeOld!: () => void;
    const gate = new Promise<void>((resolve) => { completeOld = resolve; });
    let durable: string | null = null;
    const removeItem = vi.fn(() => { durable = null; });
    const checkpoints = createDraftPersistStorage({
      getItem: () => null,
      setItem: async (_name, { state }: { state: string }) => {
        await gate;
        durable = state;
      },
      removeItem,
    });
    checkpoints.setItem(key, { state: "old draft" });
    const cleared = checkpoints.removeItem(key);
    expect(removeItem).not.toHaveBeenCalled();
    completeOld();
    await cleared;
    expect(durable).toBeNull();
    expect(removeItem).toHaveBeenCalledOnce();
  });
});


it.runIf(Boolean(process.env.PILSNER_TEST_WORKSPACE_WASM))(
  "uses Rust stamps for the same merge decisions without sending saved text",
  async () => {
    const { instance } = await WebAssembly.instantiate(readFileSync(process.env.PILSNER_TEST_WORKSPACE_WASM!), {});
    const call = bindWorkspaceEngine(instance.exports as unknown as Parameters<typeof bindWorkspaceEngine>[0]);
    const active = { lifecycle: "active" as const, version: 5, updatedAt: 100, input: { text: "local text", attachments: [] } };
    const finalized = { ...active, lifecycle: "sent" as const, input: { text: "", attachments: [] } };
    const current = { drafts: { sent: finalized, discard: active }, createModalDraft: active };
    const incoming = { drafts: { sent: active, discard: finalized, fresh: active }, createModalDraft: finalized };
    const expected = mergeDraftStoreStates(current, incoming, () => undefined);
    const result = mergeDraftStoreStates(current, incoming, <T>(request: object) => {
      expect(JSON.stringify(request)).not.toContain("local text");
      const response = call<T>(request);
      expect(response).toEqual([false, true, true, true]);
      return response;
    });
    expect(result).toEqual(expected);
    expect(result.drafts.sent).toBe(finalized);
  },
);
