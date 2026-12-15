import { readFileSync } from "node:fs";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { describe, expect, it, vi } from "vitest";
import { applyPersistedDraftStorageUpdate, flushDraftPersistStorage, useDraftStore } from ".";
import { createDraftPersistStorage } from "./persistence";
import { DRAFT_STORE_VERSION, mergeDraftStoreStates, type DraftRecord } from "./state";
import { bindWorkspaceEngine } from "@/runtime/workspace-engine";

const key = "paseo-drafts";

async function bootFromCheckpoint(raw: string) {
  await flushDraftPersistStorage();
  useDraftStore.setState({ drafts: {}, createModalDraft: null });
  await flushDraftPersistStorage();
  await AsyncStorage.setItem(key, raw);
  await useDraftStore.persist.rehydrate();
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

    await bootFromCheckpoint(after);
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
