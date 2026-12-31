import { describe, expect, it } from "vitest";
import { createRecordingCoreRegistries } from "@/core-actions/testing";
import { createKeyboardPipeline } from "./internal/pipeline";
import { createOverlayRegistry } from "./internal/overlays";
describe("DOM source adapter", () => {
  it("leaves unmodified Space to focused controls and still mutes from the workspace", async () => {
    const { attachDomKeyboardSource } = await import("./internal/sources/dom.web");
    const core = createRecordingCoreRegistries();
    const pipeline = createKeyboardPipeline({
      getContext: () => ({ isMac: false, usesDesktopBindings: false, commandCenterOpen: false }),
      keybindings: core.keybindings,
      isCapturing: () => false,
      overlays: createOverlayRegistry(),
    });
    const detach = attachDomKeyboardSource({
      keyDown: pipeline.keyDown, keyUp() {}, blur() {}, commandCenterOpen: () => false,
      subscribeCommandCenter: () => () => {}, activeScopes: () => [], subscribeScopes: () => () => {},
    });
    const control = document.createElement("div");
    control.tabIndex = 0;
    document.body.append(control);
    const space = () => new KeyboardEvent("keydown", {
      key: " ", code: "Space", bubbles: true, cancelable: true,
    });
    try {
      control.focus();
      for (const role of ["button", "checkbox", "switch", "radio", "menuitem", "menuitemcheckbox"]) {
        control.setAttribute("role", role);
        expect(control.dispatchEvent(space())).toBe(true);
      }
      expect(core.ranIds()).toEqual([]);
      control.removeAttribute("role");
      control.dispatchEvent(space());
      expect(core.ranIds()).toEqual(["paseo/message-input.voice-mute-toggle"]);
    } finally {
      detach();
      control.remove();
      pipeline.dispose();
    }
  });

  it("runs DOM input through the same resolver, preserving cancellation and cleanup", async () => {
    const { attachDomKeyboardSource } = await import("./internal/sources/dom.web");
    const core = createRecordingCoreRegistries({ "command-center-toggle-cmd-k-mac": "Cmd+J" });
    const input = document.createElement("textarea");
    input.dataset.testid = "message-input";
    document.body.append(input);
    input.focus();
    const pipeline = createKeyboardPipeline({
      getContext: () => ({ isMac: true, usesDesktopBindings: false, commandCenterOpen: false }),
      keybindings: core.keybindings,
      isCapturing: () => false,
      overlays: createOverlayRegistry(),
    });
    const detach = attachDomKeyboardSource({
      keyDown: pipeline.keyDown,
      keyUp() {},
      blur() {},
      commandCenterOpen: () => false,
      subscribeCommandCenter: () => () => {},
      activeScopes: () => [],
      subscribeScopes: () => () => {},
    });
    const event = new KeyboardEvent("keydown", {
      key: "j",
      code: "KeyJ",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(event);
    expect(core.ranIds()).toEqual(["paseo/command-center.toggle"]);
    expect(event.defaultPrevented).toBe(true);
    detach();
    input.dispatchEvent(
      new KeyboardEvent("keydown", { key: "j", code: "KeyJ", metaKey: true, bubbles: true }),
    );
    expect(core.ranIds()).toHaveLength(1);
    input.remove();
    pipeline.dispose();
  });
});
