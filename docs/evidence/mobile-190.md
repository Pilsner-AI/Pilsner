# Android composer hold-delete and delayed pill clearance

The Android 16 x86_64 emulator ran the full development APK from
[mobile-184](mobile-184.md) against a disposable Rust host and mock
agent. With the system keyboard open, the chat editor measured
79 px. A draft with 22 blank lines and five trailing characters
grew the editor to its 420 px cap. After hiding and reopening the
keyboard, Gboard hold-delete from the middle and then the end
returned the editor to 79 px. The existing `same-input-height`
assertion passed. The New workspace setup fields also cleared the
closed composer (1791 <= 2001 px) and moved up by exactly 125 px
when three newlines grew the keyboard-open editor by 125 px.

A separate development APK used the full production Android container
and the current JavaScript bundle with one fixture-only change:
mounting the production Changes pill seven seconds after a specific
mock agent view mounted. In a cold launch of that completed chat,
both Copy turn and Fork chat from here were already visible before
the pill appeared. The existing Android geometry assertion passed
after the pill appeared, and again with the system keyboard open.
This verifies the native action clearance, not loading an upstream
directory plugin on Pilsner.

The SDK captures and logs are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-190`:
`blank-chat-{before,capped,after-delete}.xml`,
`blank-chat-delete.log`, `late-pill-before.xml`,
`late-pill-after.json`, and `late-pill-ime.json`.
The delayed-pill APK SHA-256 is
`418dabb002370490b56728a56f090f6502edf1809626a70987915892a3e3778c`.

A fresh owner invitation encoded into nine QR tiles was independently
decoded off-device. The emulator opened the app camera but its
visible preview yielded no decodable code.

A separate fixture in the same Android APK container passed a still
image of that invitation to Expo Camera's native decoder. The decoded
invitation was reviewed by the native relay link, which reported the
exact fixture host ID and relay origin. Confirmation joined on a
second disposable Android AVD with a fresh relay registry. After
reinstalling the full development APK on that AVD, the saved
registration remained under Relay access and View agents loaded both
fixture agents through the real Rust relay. See
`still-qr-isolated-review.log`, `still-qr-isolated-join.log`,
`still-full-registry.log`, and `still-full-read.log` in the same evidence
directory. This verifies native still-image decoding and redemption.
Camera preview decoding and owner-side QR geometry remain open.
