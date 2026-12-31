// @vitest-environment jsdom
import React, { act, createRef } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Platform } from "react-native";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BottomSheetScope } from "@/components/ui/bottom-sheet-scope";
import { EditingTextInput } from "./text-input.native";
import type { EditingTextInputHandle } from "./types";

const bottomSheetTextInputRender = vi.hoisted(() => vi.fn());

const nativeChange = vi.hoisted(() => ({
  forwarded: null as null | Record<string, any>,
  command: vi.fn(),
  fontScale: 1,
}));

vi.mock("react-native", async (original) => {
  const actual = await original<typeof import("react-native")>();
  return {
    ...actual,
    codegenNativeCommands: () => ({ setTextAndSelection: nativeChange.command }),
    useWindowDimensions: () => ({ width: 400, height: 800, scale: 2, fontScale: nativeChange.fontScale }),
  };
});

vi.mock("@gorhom/bottom-sheet", async () => {
  const ReactModule = await import("react");
  return {
    BottomSheetTextInput: ReactModule.forwardRef<HTMLInputElement, Record<string, unknown>>(
      (props, ref) => {
        bottomSheetTextInputRender(props);
        return ReactModule.createElement("input", {
          ...props,
          ref,
          "data-bottom-sheet-input": true,
        });
      },
    ),
  };
});

vi.mock("@mattermost/react-native-paste-input", async () => {
  const ReactModule = await import("react");
  return {
    default: ReactModule.forwardRef<HTMLInputElement, Record<string, unknown>>((props, ref) => {
      nativeChange.forwarded = props;
      return ReactModule.createElement("input", { ...props, onChange: undefined, ref });
    }),
  };
});

const originalPlatform = Platform.OS;
let container: HTMLDivElement | null = null;
let root: Root | null = null;

beforeEach(() => {
  bottomSheetTextInputRender.mockClear();
  nativeChange.command.mockClear();
  nativeChange.forwarded = null;
  nativeChange.fontScale = 1;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  Platform.OS = originalPlatform;
  if (root && container) {
    act(() => {
      root?.unmount();
    });
    container.remove();
  }
  root = null;
  container = null;
});

function noop() {}

function createHandleRecorder() {
  const handleRef = createRef<EditingTextInputHandle>();
  const received: (EditingTextInputHandle | null)[] = [];
  function assignHandle(handle: EditingTextInputHandle | null) {
    received.push(handle);
    handleRef.current = handle;
  }
  return { handleRef, received, assignHandle };
}

const attachNoContentDrag = () => () => {};

describe("EditingTextInputNative", () => {
  it("uses the bottom-sheet input only inside a bottom sheet", () => {
    act(() => {
      root?.render(
        <>
          <EditingTextInput testID="outside" />
          <BottomSheetScope attachContentDrag={attachNoContentDrag}>
            <EditingTextInput testID="inside" />
          </BottomSheetScope>
        </>,
      );
    });

    expect(
      container?.querySelector('[data-testid="outside"]')?.getAttribute("data-bottom-sheet-input"),
    ).toBeNull();
    expect(bottomSheetTextInputRender).toHaveBeenCalledOnce();
    expect(bottomSheetTextInputRender.mock.calls[0]?.[0]).toMatchObject({ testID: "inside" });
  });

  it("keeps its editing handle and selection when native editing rerenders the leaf", () => {
    const { handleRef, received, assignHandle } = createHandleRecorder();
    act(() =>
      root?.render(<EditingTextInput ref={assignHandle} initialValue="initial" multiline />),
    );
    const input = container?.querySelector("textarea");
    if (!input) throw new Error("Expected native editing surface");
    const handle = handleRef.current;
    act(() => {
      handle?.focus();
      const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
      if (!setValue) throw new Error("Expected input value setter");
      setValue.call(input, "native edit");
      input.setSelectionRange(2, 5);
      input.dispatchEvent(new InputEvent("input", { bubbles: true, data: "native edit" }));
    });
    expect(handleRef.current).toBe(handle);
    expect(received).toEqual([handle]);
    expect(handle?.getText()).toBe("native edit");
    expect([input.selectionStart, input.selectionEnd]).toEqual([2, 5]);
    expect(document.activeElement).toBe(input);
    act(() => root?.unmount());
    root = null;
    expect(received).toEqual([handle, null]);
  });

  it("clears text via clear() when replaceText receives an empty string", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(<EditingTextInput ref={handleRef} initialValue="initial" onChangeText={noop} />);
    });

    expect(handleRef.current?.getText()).toBe("initial");

    act(() => {
      handleRef.current?.replaceText("");
    });

    expect(handleRef.current?.getText()).toBe("");
  });

  it("replaces the native input when resetting the editor", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(
        <EditingTextInput
          ref={handleRef}
          initialValue="line one\nline two\nline three"
          onChangeText={noop}
        />,
      );
    });
    const grownInput = container?.querySelector("input");
    const handle = handleRef.current;

    act(() => {
      handleRef.current?.reset();
    });

    expect(container?.querySelector("input")).not.toBe(grownInput);
    expect(handleRef.current).toBe(handle);
  });

  it("restores focus after replacing a reset native input", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(<EditingTextInput ref={handleRef} initialValue="message" />);
    });
    const originalInput = container?.querySelector("input");
    if (!originalInput) throw new Error("Expected native input");
    Object.assign(originalInput, { isFocused: () => true });
    originalInput.focus();

    act(() => {
      handleRef.current?.reset();
    });

    expect(document.activeElement).toBe(container?.querySelector("input"));
  });

  it("focuses the replacement input when focus is requested before an editor reset remounts", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(<EditingTextInput ref={handleRef} initialValue="stale" />);
    });
    const originalInput = container?.querySelector("input");
    if (!originalInput) throw new Error("Expected native input");
    const originalFocus = vi.spyOn(originalInput, "focus");

    act(() => {
      handleRef.current?.reset();
      handleRef.current?.focus();
    });

    const replacementInput = container?.querySelector("input");
    expect(replacementInput).not.toBe(originalInput);
    expect(originalFocus).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(replacementInput);
  });

  it("drops a pending focus restore when blur is requested before an editor reset remounts", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(<EditingTextInput ref={handleRef} initialValue="stale" />);
    });
    const originalInput = container?.querySelector("input");
    if (!originalInput) throw new Error("Expected native input");
    Object.assign(originalInput, { isFocused: () => true });
    originalInput.focus();

    act(() => {
      handleRef.current?.reset();
      handleRef.current?.blur();
    });

    expect(document.activeElement).not.toBe(container?.querySelector("input"));
  });

  it("updates textRef and text when replaceText receives non-empty text", () => {
    const handleRef = createRef<EditingTextInputHandle>();

    act(() => {
      root?.render(<EditingTextInput ref={handleRef} initialValue="hello" />);
    });

    expect(handleRef.current?.getText()).toBe("hello");

    act(() => {
      handleRef.current?.replaceText("world", { start: 0, end: 5 });
    });

    expect(handleRef.current?.getText()).toBe("world");
  });
});


describe("iOS text ownership", () => {
  // Model the callbacks received from Fabric, not the real UIKit marked range.
  function edit(text: string, eventCount: number) {
    act(() => {
      nativeChange.forwarded?.onChange?.({ nativeEvent: { text, eventCount } });
      nativeChange.forwarded?.onChangeText?.(text);
    });
  }

  it("keeps the iOS seed stable through middle-of-text updates and layout-only rerenders", () => {
    Platform.OS = "ios";
    const ref = createRef<EditingTextInputHandle>();
    const onChangeText = vi.fn();
    const render = (height: number, fontSize = 16) => act(() => {
      root?.render(<EditingTextInput ref={ref} onPasteImages={noop} onChangeText={onChangeText}
        initialValue="abc xyz" style={{ height, fontSize }} multiline />);
    });
    render(40);
    const input = container?.querySelector("input");
    edit("abc n xyz", 4);
    render(80);
    expect(nativeChange.forwarded?.defaultValue).toBe("abc xyz");
    edit("abc ni xyz", 5);
    render(80);
    expect(nativeChange.forwarded?.defaultValue).toBe("abc xyz");
    expect(ref.current?.getText()).toBe("abc ni xyz");
    expect(onChangeText.mock.calls).toEqual([["abc n xyz"], ["abc ni xyz"]]);
    expect(nativeChange.command).not.toHaveBeenCalled();
    expect(container?.querySelector("input")).toBe(input);

    render(80, 18);
    expect(nativeChange.forwarded?.defaultValue).toBe("abc ni xyz");
    edit("abc nih xyz", 6);
    nativeChange.fontScale = 1.25;
    render(80, 18);
    expect(nativeChange.forwarded?.defaultValue).toBe("abc nih xyz");
  });

  it("primes an empty iOS view once and uses the latest native event counter for app writes", () => {
    Platform.OS = "ios";
    const ref = createRef<EditingTextInputHandle>();
    const render = () => act(() => root?.render(<EditingTextInput ref={ref} onPasteImages={noop} />));
    render();
    const first = container?.querySelector("input");
    edit("first", 9);
    expect(nativeChange.forwarded?.defaultValue).toBe("first");
    edit("first draft", 11);
    render();
    expect(nativeChange.forwarded?.defaultValue).toBe("first");
    act(() => ref.current?.replaceText("replacement", { start: 2, end: 7 }));
    expect(nativeChange.command).toHaveBeenLastCalledWith(first, 11, "replacement", 2, 7);
    expect(ref.current?.getText()).toBe("replacement");
    expect(nativeChange.forwarded?.defaultValue).toBe("first");

    const oldCallbacks = nativeChange.forwarded;
    act(() => {
      ref.current?.reset();
      ref.current?.replaceText("next draft");
    });
    const second = container?.querySelector("input");
    expect(second).not.toBe(first);
    expect(nativeChange.forwarded?.defaultValue).toBe("next draft");
    expect(nativeChange.command).toHaveBeenCalledTimes(1);
    act(() => {
      oldCallbacks?.onChange?.({ nativeEvent: { text: "old draft", eventCount: 12 } });
      oldCallbacks?.onChangeText?.("old draft");
    });
    expect(ref.current?.getText()).toBe("next draft");
    act(() => ref.current?.replaceText(""));
    expect(nativeChange.command).toHaveBeenLastCalledWith(second, 0, "", -1, -1);
  });

  it("keeps Android remeasurement on every native edit", () => {
    Platform.OS = "android";
    act(() => root?.render(<EditingTextInput onPasteImages={noop} initialValue="line" multiline />));
    edit("line\nmore", 1);
    expect(nativeChange.forwarded?.defaultValue).toBe("line\nmore");
    edit("", 2);
    expect(nativeChange.forwarded?.defaultValue).toBe("");
    expect(nativeChange.command).not.toHaveBeenCalled();
  });
});
