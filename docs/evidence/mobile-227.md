# Android composer follow-up

The offline Android 16 x86_64 foldable ran at 2076 x 2152. It used the
mobile-221 inspector APK and its corresponding Metro project against a
fresh Rust mock host. This is not a build of this commit.

The pinned late overlay requires an installed directory plugin. An
authenticated SDK client received `unsupported request
plugin.directory.install.request` from the Rust host. The completed chat
showed Copy turn and Fork chat from here, but no plugin pill was installed.
The separate late built-in pill test in [mobile-190](mobile-190.md)
still applies. This does not close the pinned overlay scenario.

In the existing chat, tapping `resolution-fixture.txt` above Gboard
inserted it and left Gboard open. Explicitly selecting the primary
emulator display produced valid full-size PNGs. The implicit capture
had prefixed the PNG with an Android diagnostic.

In the New workspace draft, Gboard dismissed during a confirmed 6500 ms
Hermes stall. The capture finished 3433 ms before helper completion.
Against the focused keyboard-hidden baseline, a 1296 x 560 crop of the
composer and surrounding content changed 0.033% during and after the stall
versus 31.823% with Gboard open (RGB difference above 8).
No New Agent in-stall result or draft autocomplete pass was obtained.

Artifacts: `/srv/meshify/.meshify-work/build/pilsner/evidence/mobile227/`.
See `pinned-plugin-wire.log`, `autocomplete-fixed/`,
`new-workspace-retry-stall.log`, `new-workspace-retry-pixels.log` and
`new-workspace-retry-*.capture`. No physical device or iOS was tested.

## Draft autocomplete and first-party overlay

The modified Metro bundle keeps the selected project directory available
for file autocomplete while the draft is still waiting for a provider.
Using the same APK, both New Agent and New workspace showed
`resolution-fixture.txt` above Gboard with Select model still unresolved.
Tapping it inserted the file, closed the suggestion list and left
Gboard open. See `new-agent-autocomplete/` and
`new-workspace-autocomplete/`. Eleven focused unit tests passed. The live test suite did not load under the reused dependencies (unexpected type syntax).

The New Agent composer also returned to its keyboard-hidden layout during
a confirmed 6500 ms Hermes stall. The capture finished 4870 ms before the
helper confirmed completion. The full pane-width composer crop changed
0.034% during the stall and 0.000% afterward, compared with 62.016% when
Gboard was open. See `new-agent-confirmed-stall.log` and
`new-agent-confirmed-pixels.log`.

A fixture-only Metro change mounted the production Changes pill 14 seconds
after the completed mock chat opened. Copy turn and Fork chat from here
were visible before it arrived. Both ended at y=1667 with the pill starting
at y=1719 when the keyboard was closed. With Gboard open both ended at y=926
and the pill started at y=978. The pinned footer geometry assertion passed
in both states. This exercises the first-party pill on Android; the pinned
directory plugin installation remains unsupported. See
`late-first-party-pill-fixture.diff`, `overlay-cold-3.xml`, and
`overlay-registered{,-ime}-geometry.log`.
