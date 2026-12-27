# Android Explorer, composer, and pairing checks

A disposable Android 16 x86_64 foldable emulator, `Pilsner214`, connected
by password over ADB reverse to an isolated Rust host using the synthetic
mock provider. The installed release-mode development APK was the same
`app.pilsner.mobile.debug` build as [mobile-184](mobile-184.md), SHA-256
`754c10f90bf659de21533e56b085f4e69f092450037660b4a2a4ef17de13ee6e`.
These checks qualify that binary, not a build of this commit.

- Explorer geometry (`UI-29AB5A7F72CF`): with the emulator open at
  2076 x 2152 px, dragging the native handle moved the Explorer's left edge
  from x=1296 to x=1157, increasing its width from 780 to 919 px. The
  composer input's right edge moved from x=1216 to x=1077, keeping the
  80 px gap. Closing and reopening Explorer, then force-stopping and
  relaunching the app, preserved the 919 px dock width. On the 1080 x 2424
  px closed display, Explorer opened as a full-width overlay with a
  backdrop and no resize handle. Unfolding restored the dock at x=1157
  with the same process ID. With Explorer closed, the fold harness also
  verified wide, compact, and wide workspace tabs across both transitions.
- Composer: with Gboard open, `@resolution` showed the file suggestion
  above the composer. The popover ended at y=1051, the composer started at
  y=1080, and the keyboard started at y=1372. Tapping the suggestion
  inserted `"resolution-fixture.txt"`, closed the popover, and kept Gboard
  open. The composer and attachment button remained above the keyboard;
  the one-line input height matched its keyboard-closed height.
- Chat overlays: the model picker showed the selected mock model with
  Gboard initially open and closed. The attachment menu opened in both
  states, and its issue or PR action showed the search picker. With
  Gboard initially open, tapping outside the picker returned to the
  composer. The separate late plugin pill and the new-agent and
  new-workspace composer hosts were not exercised.
- Pairing: the password session passed the guarded Android harness.
  Settings > Host > Devices > Pair a device > Relay directed the user to
  Pilsner Desktop on the host and exposed no enable, invitation, or QR
  controls. Owner QR generation and live camera decoding were not tested.
- The Hermes helper now requires a successful debugger response reporting
  the requested elapsed time. A local mock debugger verified rejection
  of protocol errors, JavaScript exceptions, short evaluations, and
  disconnects, and accepted a completed evaluation. Neither guarded
  Metro port exposed an app inspector target, so keyboard behavior
  during an actual Hermes stall remains unverified.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-214/`:
`explorer-*.xml`, `explorer-fold-pids.log`,
`fold-with-dock-closed.log`, `keyboard-open.xml`,
`autocomplete-{before,after}.{json,png}`, `autocomplete.log`,
`{model,attachments,forge}-{open,closed}.json`, `overlays-open.log`,
`pairing.log`, and `stall-helper.log`.
