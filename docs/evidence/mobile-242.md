# Android composer placement and Hermes follow-up

A guarded, offline Android 16 x86_64 foldable emulator ran at 2076 x 2152
px. Only `app.pilsner.mobile.debug` was installed. The native dev client
was the mobile-221 APK (SHA-256
`c3950c89febbb29b90d00e5dcb245ff3d51d73ffb1207d3e0b6de4aa8091c357`);
Metro served the app from `baa72b04` in the same isolated namespace.
The fixture used a fresh password session, mock agent, and Rust host.

- `MOBILE-19D6596C267B`: Gboard dismissed during a confirmed 6500 ms
  Hermes evaluation in the completed chat. The in-stall frame was
  captured 4284 ms before the debugger confirmed completion. In the
  full-width, 560 px composer crop, RGB channels changing by more than
  8 accounted for 62.0052% with Gboard open and 0.0204% during and after
  dismissal. [Mobile-227](mobile-227.md) covers both draft composers.
- `MOBILE-F23B08F432FA`: the pinned containment assertion passed on
  this bundle in existing chat and New Workspace. The editor roots
  ended at y=1333 and y=1226 respectively; the IME started at y=1372.
  Earlier Android runs cover the New Agent containment, draft growth,
  and hold-delete assertions. This run did not repeat the entire
  pinned keyboard script.
- `MOBILE-F7DA08409C8C`: the guarded runner now accepts a same-state
  reference snapshot and checks both keyboard states. New Workspace
  file selection passed with Gboard open and hidden. The chat command
  query `/mo` found and inserted `/mock` with Gboard open. All three
  popovers kept a 29 px gap above the composer. Taps removed the
  popover and inserted the match; Gboard stayed open in open mode.
  Prior mobile-227 captures cover open file suggestions in all three
  hosts. The pinned before-keyboard ordering and complete command/file
  matrix are not qualified by these runs.
- `MOBILE-9B8CC3271DD1`: mobile-227 used a delayed first-party Changes
  pill and passed the same Android footer geometry assertion with
  Gboard closed and open. The pinned directory plugin RPC is deliberately
  unsupported. These results do not qualify third-party plugin loading.

Evidence is in `/srv/meshify/.meshify-work/build/pilsner/evidence/desktop242/`:
`apk-identity.log`, `metro-current.log`, `workspace-open/`,
`workspace-closed/retry.log` and its captures, `chat-command/`, and
`chat-stall/`. No iOS or physical device was tested.

The current Metro bundle also repeated the first-party overlay check with
a disposable fixture that mounted the production Changes pill 14 seconds
after the completed chat opened. Before it mounted, both turn actions
were visible and the pill was absent. After it mounted, both action
bottoms were 1667 px and the pill top was 1719 px. With Gboard open,
the action bottoms were 926 px and the pill top was 978 px. The pinned
footer assertion passed in both states. See `overlay/fixture.patch`,
`overlay/cold-before.json`, `overlay/cold-after.log`, and
`overlay/open-ime.log`. The fixture was removed from the checkout.

The same emulator also passed the New Agent file selection with Gboard
open and hidden, while Select model was unresolved. Both layouts kept a
29 px popover gap, and the open composer passed the containment assertion
with its root ending at y=1333 and the IME starting at y=1372. The
overlay probe was scoped to the completed chat only. See `agent-open/`
and `agent-closed/`.
