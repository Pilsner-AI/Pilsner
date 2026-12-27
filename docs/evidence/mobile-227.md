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
