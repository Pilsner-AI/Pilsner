/** @vitest-environment jsdom */
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";

const { openTab, stop, guide, target } = vi.hoisted(() => ({
  openTab: vi.fn(),
  stop: vi.fn(),
  guide: vi.fn(async (..._args: unknown[]) => 1),
  target: vi.fn(async (..._args: unknown[]) => true),
}));
vi.hoisted(() => {
  (globalThis as unknown as { __DEV__: boolean }).__DEV__ = false;
});
vi.mock("@react-native-async-storage/async-storage", () => ({
  default: {
    getItem: async () => null,
    setItem: async () => undefined,
    removeItem: async () => undefined,
  },
}));
vi.mock("@/attachments/service", () => ({
  garbageCollectAttachments: async () => undefined,
}));
vi.mock("@/panels/pane-context", () => ({
  usePaneContext: () => ({ serverId: "host-fixture", openTab }),
}));
vi.mock("@/desktop/host", () => ({
  getDesktopHost: () => ({ browser: { setGuide: guide, guideTarget: target } }),
  isElectronRuntime: () => true,
  isElectronRuntimeMac: () => false,
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key.split(".").at(-1) }),
}));
vi.mock("react-native", () => ({
  Platform: { OS: "web" },
  View: ({ children }: React.PropsWithChildren) => <div>{children}</div>,
  Text: ({ children }: React.PropsWithChildren) => <span>{children}</span>,
}));
vi.mock("react-native-unistyles", () => ({
  StyleSheet: { create: () => ({}) },
}));
vi.mock("@/components/ui/button", () => ({
  Button: ({
    disabled,
    children,
    onPress,
  }: React.PropsWithChildren<{
    disabled?: boolean;
    onPress: () => void;
  }>) => (
    <button disabled={disabled} onClick={onPress}>
      {children}
    </button>
  ),
}));
vi.mock("@/components/ui/dropdown-menu", () => ({
  DropdownMenu: ({ children }: React.PropsWithChildren) => (
    <div>{children}</div>
  ),
  DropdownMenuContent: ({ children }: React.PropsWithChildren) => (
    <div>{children}</div>
  ),
  DropdownMenuTrigger: ({
    children,
    disabled,
  }: React.PropsWithChildren<{ disabled?: boolean }>) => (
    <button disabled={disabled}>{children}</button>
  ),
  DropdownMenuItem: ({
    children,
    onSelect,
  }: React.PropsWithChildren<{ onSelect: () => void }>) => (
    <button onClick={onSelect}>{children}</button>
  ),
}));
vi.mock("@/components/ui/form-field", () => ({
  FormTextInput: (props: {
    accessibilityLabel: string;
    onChangeText: (value: string) => void;
    maxLength: number;
  }) => (
    <textarea
      aria-label={props.accessibilityLabel}
      maxLength={props.maxLength}
      onInput={(event) => props.onChangeText(event.currentTarget.value)}
    />
  ),
}));

import { BrowserGuidePanel } from "./browser-guide.electron";
import { createGuideNoteDraft, GUIDE_NOTE_LIMIT } from "./guide-note-draft";
import { buildDraftStoreKey } from "@/stores/draft-keys";
import { useDraftStore } from "@/stores/draft-store";
import { useWorkspaceDraftSubmissionStore } from "@/stores/workspace-draft-submission-store";

it("opens only an explicit text handoff as an editable fresh draft, and discards a cancelled note", async () => {
  const draftStore = useDraftStore.getState();
  const initial = buildDraftStoreKey({
    serverId: "host-fixture",
    agentId: "existing",
  });
  draftStore.replaceDraftText({ draftKey: initial, text: "Preexisting draft" });

  const container = document.createElement("div");
  const root = createRoot(container);
  const click = async (name: string) => {
    const button = [...container.querySelectorAll("button")].find(
      (b) => b.textContent === name
    );
    expect(button).toBeDefined();
    await act(() => button?.click());
  };
  const type = (text: string) =>
    act(() => {
      const entry = container.querySelector("textarea")!;
      entry.value = text;
      entry.dispatchEvent(new Event("input", { bubbles: true }));
    });

  try {
    // A different document key remounts the Guide, just as it does in BrowserPane.
    const mount = (key: string) =>
      act(() => {
        root.render(
          <BrowserGuidePanel
            key={key}
            browserId="browser-fixture"
            onStop={stop}
          />
        );
      });
    await mount("first");
    await click("writeNote");
    await type("Discard at navigation");
    await mount("second");
    expect(container.querySelector("textarea")).toBeNull();
    expect(openTab).not.toHaveBeenCalled();

    await click("writeNote");
    const accept = () =>
      [...container.querySelectorAll("button")].find(
        (b) => b.textContent === "openDraft"
      )!;
    expect(accept().disabled).toBe(true);
    await type("Discard manually");
    await click("cancel");
    expect(openTab).not.toHaveBeenCalled();

    await click("writeNote");
    await type("  Check the download button.\nUse the demo account.  ");
    expect(openTab).not.toHaveBeenCalled();
    await click("openDraft");
    expect(stop).toHaveBeenCalledTimes(1);
    expect(openTab).toHaveBeenCalledTimes(1);
    const target = openTab.mock.calls[0][0];
    expect(target).toEqual({ kind: "draft", draftId: expect.any(String) });
    const key = buildDraftStoreKey({
      serverId: "host-fixture",
      agentId: "",
      draftId: target.draftId,
    });
    expect(draftStore.getDraftInput(key)).toEqual({
      text: "Check the download button.\nUse the demo account.",
      attachments: [],
    });
    expect(
      useWorkspaceDraftSubmissionStore.getState().pendingByDraftId[
        target.draftId
      ]
    ).toBeUndefined();
    expect(draftStore.getDraftInput(initial)?.text).toBe("Preexisting draft");
    expect(guide.mock.calls.every((args: unknown[]) => args[1] === null)).toBe(
      true
    );
  } finally {
    await act(() => root.unmount());
  }
});

it("refuses empty, oversized or unscoped draft input", () => {
  expect(createGuideNoteDraft("host-fixture", "   ")).toBeNull();
  expect(
    createGuideNoteDraft("host-fixture", "a".repeat(GUIDE_NOTE_LIMIT + 1))
  ).toBeNull();
  expect(createGuideNoteDraft("", "A note")).toBeNull();
});

it("requires a highlighted generation and a separate preview before enabling keyboard focus", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  const control = (name: string) =>
    [...container.querySelectorAll("button")].find(
      (button) => button.textContent === name
    )!;
  const click = (name: string) => act(() => control(name).click());
  target.mockClear();
  guide.mockClear();
  const guestFocus = vi.fn(() => true);
  try {
    await act(() =>
      root.render(
        <BrowserGuidePanel
          browserId="browser-fixture"
          focusAvailable
          captureGuestFocus={() => guestFocus}
          onStop={stop}
        />
      )
    );
    expect(control("previewChoice").disabled).toBe(true);
    expect(control("moveFocus").disabled).toBe(true);
    await click("buttons");
    expect(control("previewChoice").disabled).toBe(false);
    expect(control("moveFocus").disabled).toBe(true);
    await click("choice");
    const generation = guide.mock.calls[0][2];
    expect(target).toHaveBeenCalledExactlyOnceWith(
      "browser-fixture",
      generation,
      1,
      "preview"
    );
    expect(control("moveFocus").disabled).toBe(false);
    let complete!: (success: boolean) => void;
    target.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          complete = resolve;
        })
    );
    await click("moveFocus");
    expect(guestFocus).not.toHaveBeenCalled();
    await act(() => complete(true));
    expect(guestFocus).toHaveBeenCalledTimes(1);
    expect(target.mock.calls[1]).toEqual([
      "browser-fixture",
      generation,
      1,
      "focus",
    ]);
    expect(control("moveFocus").disabled).toBe(true);
    await click("fields");
    expect(control("previewChoice").disabled).toBe(true);
    expect(target).toHaveBeenCalledTimes(2);
  } finally {
    await act(() => root.unmount());
  }
});
