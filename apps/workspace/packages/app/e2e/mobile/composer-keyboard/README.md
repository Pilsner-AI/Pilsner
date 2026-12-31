# Composer keyboard fixture

Run `ios.mjs` with the disposable host and app described in the internal
[iOS keyboard setup notes](../../../../../../../docs/evidence/ios-keyboard-harness-20261229.md).
The automated journey uses committed text and checks autocomplete placement,
keyboard visibility, and selection. It does not produce marked text from an
iOS input method.

On the approved iOS simulator or device, use that same development app and
disposable workspace for the following additional REL-001 check. Enable the
Japanese Kana or Romaji keyboard and the Korean keyboard in iOS, and show the
software keyboard. Do not use the pasteboard, fixture `fill`, or automation
`type` to enter the text that is supposed to be composing.

1. In the existing chat, enter and commit two short words separated by two
   spaces. Tap between the spaces. With the Japanese keyboard, type a few
   syllables without accepting a candidate. Confirm that the composing text,
   candidate row and suffix remain visible and the caret does not move to the
   end. Extend the reading, accept a candidate, and type one more character at
   the insertion point. Confirm that the prefix and suffix are unchanged.
2. Repeat using a few grouped Korean jamo, including backspace before the
   syllable is committed. Confirm that the grouping is not interrupted, that
   the suffix stays present, and that the final syllable stays in the middle.
3. Repeat in the workspace draft tab and the New Workspace composer. Include
   one wrapped draft and ensure the editor grows and shrinks. Select a file
   autocomplete item after committing composition; verify the exact inserted
   text and the next typed character's position. Switch drafts and back to
   confirm the committed text remains in the original draft.
4. Record the language, OS/runtime, surface, and expected/actual suffix and
   caret position for every case. Avoid screenshots of real agent sessions.

The Linux native-prop fixture verifies the callbacks, not UIKit composition.
The simulator and device checks remain unqualified until run on iOS.
