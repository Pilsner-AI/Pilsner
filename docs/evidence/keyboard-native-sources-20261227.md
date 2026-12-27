# Native keyboard source qualification

The source-level keyboard contract was qualified on 2026-12-27 from the
current Pilsner checkout in an isolated Meshify slot.

Passed:

- Vitest unit run: `native-shortcuts.test.ts`,
  `native-terminal-keyboard.test.ts`, and `keyboard-shortcut-routing.test.ts`;
  3 files and 29 tests passed.
- App configuration run: `app.config.test.ts`; 16 tests passed, including the
  hardware-keyboard scene integration checks.
- Vitest Chromium run with `/usr/bin/google-chrome`:
  `native-shortcuts.browser.test.ts`; 1 browser test passed.

The tests cover native shortcut resolution, terminal key ownership, iOS claim
calculation, Android/native routing contracts, scene configuration and the DOM
adapter using the same resolver. Physical iOS and Android device qualification
remains a separate platform release check.
