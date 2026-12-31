// Modified for Pilsner: keep the iOS native editor's marked text in its own buffer.
import React, {
  forwardRef,
  useCallback,
  useImperativeHandle,
  useRef,
  useReducer,
  useState,
} from "react";
import {
  codegenNativeCommands, Platform, StyleSheet, TextInput, useWindowDimensions,
  type TextInputProps, type TextStyle,
} from "react-native";
import { KeyboardController } from "react-native-keyboard-controller";
import { BottomSheetTextInput } from "@gorhom/bottom-sheet";
import PasteInput, {
  type PastedFile,
  type PasteTextInputInstance,
} from "@mattermost/react-native-paste-input";
import { useIsInsideBottomSheet } from "@/components/ui/bottom-sheet-scope";
import { reportNativeUserActivity } from "@/hooks/native-user-activity";
import type { EditingTextInputHandle, EditingTextInputProps } from "./types";

type NativeInput = (TextInput | PasteTextInputInstance) & {
  blur(): void;
  focus(): void;
  isFocused?(): boolean;
  clear?(): void;
  replaceText?(text: string, selection?: { start: number; end: number }): void;
  setNativeProps?(props: { text?: string; selection?: { start: number; end: number } }): void;
  setSelection?(start: number, end: number): void;
  getNativeRef?(): unknown;
};

type Selection = { start: number; end: number };
type NativeChange = Parameters<NonNullable<TextInputProps["onChange"]>>[0];
const commands = codegenNativeCommands<{
  setTextAndSelection: (view: React.ComponentRef<typeof TextInput>, count: number,
    text: string, start: number, end: number) => void;
}>({ supportedCommands: ["setTextAndSelection"] });

// Geometry changes (for example the composer's measured height) must not write
// text back. Only attributes that change the way the text is drawn belong here.
const textAttributes = [
  "color", "fontFamily", "fontSize", "fontStyle", "fontWeight", "fontVariant",
  "letterSpacing", "lineHeight", "textAlign", "textDecorationColor",
  "textDecorationLine", "textDecorationStyle", "textTransform", "writingDirection",
] as const satisfies readonly (keyof TextStyle)[];

function drawingKey(props: TextInputProps, fontScale: number): string {
  const style = StyleSheet.flatten(props.style);
  return JSON.stringify([
    props.allowFontScaling, props.maxFontSizeMultiplier, props.multiline,
    props.allowFontScaling === false ? 1 : fontScale,
    ...textAttributes.map(attribute => style?.[attribute]),
  ]);
}

export const EditingTextInput = forwardRef<EditingTextInputHandle, EditingTextInputProps>(
  function EditingTextInputNative(allProps, ref) {
    const isInsideBottomSheet = useIsInsideBottomSheet();
    const {
      initialValue = "",
      onChangeText,
      onChange,
      onPasteImages,
      onPasteError,
      variant = isInsideBottomSheet ? "bottom-sheet" : "default",
      value: _,
      defaultValue: __,
      ...props
    } = allProps as EditingTextInputProps & { value?: unknown; defaultValue?: unknown };
    const inputRef = useRef<NativeInput | null>(null);
    const textRef = useRef(initialValue);
    const ios = Platform.OS === "ios";
    const { fontScale } = useWindowDimensions();
    const drawing = ios ? drawingKey(props, fontScale) : "";
    const iosValue = useRef({ drawing, seed: initialValue });
    const iosEventCount = useRef(0);
    const iosViewRevision = useRef(0);
    // Resetting the editor swaps the native input to reset intrinsic multiline
    // sizing. Text replacement (including an empty buffer) keeps the input mounted.
    // Until React commits that swap, `inputRef` still points at the doomed
    // instance: focusing it asks Android for the keyboard and then tears the
    // focused view down, which cancels the show. Fabric also runs view
    // commands before mount items, so a focus command sent alongside the swap
    // reaches a view that is not attached yet and the IME ignores it. Focus is
    // therefore carried by the replacement's `autoFocus`, which native applies
    // once the view is attached.
    const isAwaitingReplacementRef = useRef(false);
    const [replacement, setReplacement] = useState({ revision: 0, autoFocus: false });
    // Fabric re-measures the Android input when its `text` prop changes. A native edit only
    // refreshes a cached spannable, and batched IME deletes (Gboard hold-to-delete) leave the
    // measured height at the previous content, so an emptied draft keeps several lines. Render
    // again after every edit so `defaultValue` carries the current text and the input is
    // re-measured. Only this leaf renders; the composer stays isolated from typing.
    const [, bumpTextRevision] = useReducer((revision: number) => revision + 1, 0);

    const assignInputRef = useCallback((input: NativeInput | null) => {
      inputRef.current = input;
      if (input) isAwaitingReplacementRef.current = false;
    }, []);

    const writeText = useCallback((nextText: string, selection?: Selection) => {
      textRef.current = nextText;
      const input = inputRef.current;
      if (ios) {
        if (isAwaitingReplacementRef.current) {
          // The next mount, not the old view, owns this buffer.
          iosValue.current.seed = nextText;
          return;
        }
        const native = input?.getNativeRef?.() ?? input;
        if (native) {
          commands.setTextAndSelection(native as React.ComponentRef<typeof TextInput>,
            iosEventCount.current, nextText, selection?.start ?? -1, selection?.end ?? -1);
        }
        // iOS measures an empty default as placeholder text. Prime once even
        // when the first edit came from the app instead of the keyboard.
        if (!iosValue.current.seed && nextText) bumpTextRevision();
        return;
      }
      if (input?.replaceText) {
        input.replaceText(nextText, selection);
        return;
      }
      if (nextText === "") {
        input?.clear?.();
        return;
      }
      input?.setNativeProps?.({ text: nextText, ...(selection ? { selection } : {}) });
      if (selection) input?.setSelection?.(selection.start, selection.end);
    }, [ios]);

    const setReplacementFocus = useCallback((autoFocus: boolean) => {
      setReplacement((current) => ({ ...current, autoFocus }));
    }, []);

    useImperativeHandle(
      ref,
      () => ({
        focus: () => {
          if (isAwaitingReplacementRef.current) {
            setReplacementFocus(true);
            return;
          }
          const input = inputRef.current;
          // Back and the keyboard's hide key close Android's keyboard but leave the input
          // focused, and React Native skips focus() on a focused input. Ask for the keyboard back.
          if (Platform.OS === "android" && input?.isFocused?.()) {
            KeyboardController.setFocusTo("current");
            return;
          }
          input?.focus();
        },
        blur: () => {
          if (isAwaitingReplacementRef.current) {
            setReplacementFocus(false);
            return;
          }
          inputRef.current?.blur();
        },
        isFocused: () => inputRef.current?.isFocused?.() ?? false,
        getText: () => textRef.current,
        replaceText: writeText,
        setSelection: (selection) => {
          if (inputRef.current?.setSelection) {
            inputRef.current.setSelection(selection.start, selection.end);
            return;
          }
          inputRef.current?.setNativeProps?.({ selection });
        },
        reset: () => {
          textRef.current = "";
          const autoFocus = inputRef.current?.isFocused?.() ?? false;
          if (ios) {
            iosViewRevision.current += 1;
            iosEventCount.current = 0;
            iosValue.current.seed = "";
          } else if (inputRef.current?.replaceText) {
            inputRef.current.replaceText("");
          } else {
            inputRef.current?.clear?.();
          }
          isAwaitingReplacementRef.current = true;
          setReplacement((current) => ({ revision: current.revision + 1, autoFocus }));
        },
        getNativeRef: () => inputRef.current?.getNativeRef?.() ?? inputRef.current,
      }),
      [ios, setReplacementFocus, writeText],
    );

    const handleNativeChange = useCallback((event: NativeChange) => {
      if (ios) {
        if (replacement.revision !== iosViewRevision.current) return;
        iosEventCount.current = event.nativeEvent.eventCount;
      }
      onChange?.(event);
    }, [ios, onChange, replacement.revision]);

    const handleChangeText = useCallback(
      (nextText: string) => {
        // A queued callback from the removed editor cannot update a new draft.
        if (ios && replacement.revision !== iosViewRevision.current) return;
        textRef.current = nextText;
        // Soft and hardware keyboards type without touching the app's root view.
        reportNativeUserActivity();
        onChangeText?.(nextText);
        if (!ios || (!iosValue.current.seed && nextText)) bumpTextRevision();
      },
      [ios, onChangeText, replacement.revision],
    );
    const handlePaste = useCallback(
      (error: string | null | undefined, files: PastedFile[]) => {
        if (error) {
          onPasteError?.(error);
        } else if (files.length > 0) {
          onPasteImages?.(files);
        }
      },
      [onPasteError, onPasteImages],
    );

    const autoFocus = replacement.revision === 0 ? props.autoFocus : replacement.autoFocus;

    if (ios && (iosValue.current.drawing !== drawing || !iosValue.current.seed)) {
      iosValue.current = { drawing, seed: textRef.current };
    }
    const defaultValue = ios ? iosValue.current.seed : textRef.current;

    if (onPasteImages || onPasteError) {
      return (
        <PasteInput
          {...props}
          autoFocus={autoFocus}
          key={replacement.revision}
          ref={assignInputRef as React.Ref<PasteTextInputInstance>}
          defaultValue={defaultValue}
          onChange={handleNativeChange}
          onChangeText={handleChangeText}
          onPaste={handlePaste}
        />
      );
    }
    if (variant === "bottom-sheet") {
      return (
        <BottomSheetTextInput
          {...props}
          autoFocus={autoFocus}
          key={replacement.revision}
          ref={assignInputRef as unknown as React.Ref<never>}
          defaultValue={defaultValue}
          onChange={handleNativeChange}
          onChangeText={handleChangeText}
        />
      );
    }
    return (
      <TextInput
        {...props}
        autoFocus={autoFocus}
        key={replacement.revision}
        ref={assignInputRef as React.Ref<TextInput>}
        defaultValue={defaultValue}
        onChange={handleNativeChange}
        onChangeText={handleChangeText}
      />
    );
  },
);
