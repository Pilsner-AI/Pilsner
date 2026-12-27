# Android autocomplete ordering and QR calibration follow-up

The guarded Android 16 x86_64 Pilsner242 emulator ran only
`app.pilsner.mobile.debug` against an isolated mock host and Metro from
this checkout. The complete command/file matrix passed for chat, New Agent,
and New Workspace in all three orderings: keyboard closed, suggestion
opened before Gboard, and Gboard already open. Each suggestion was tapped,
the exact file or command text was inserted, and the popover disappeared.
The 16 captures all measured a 29 px gap between the popover bottom and
composer top. The before-keyboard snapshots contained the popover while
the IME dump reported `visible=false`; after switching to Gboard, the
same visible row remained tappable. The New Agent model was selected from
the real mock model list before its checks.

Evidence is under
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop242/ordering/`.
The exact pass rows are in each `*/run.log`; `chat-file-before/` and
`agent-file-before/` include the pre-IME accessibility snapshots.

For QR calibration, a second guarded AVD used the native
`imagefile:` back-camera feed. The scanner opened the production
`expo-camera` view, Android granted camera permission normally, and
CameraService reported camera 10 owned by `app.pilsner.mobile.debug`.
A calibrated 267 px invitation QR was centered completely inside the
260 px guide after an owner invitation was issued by the disposable Rust
host. The live preview showed the whole QR, unlike the earlier
edge-clipped fixture. The camera frame and live preview are in
`desktop242/qr/{camera-frame.png,control-live.png,control-live-small.png}`.
The native decoder did not emit a scan callback before the AVD was
stopped; no pairing success is claimed. The earlier mobile-231 callback
tests still cover valid, invalid, duplicate, and late callback handling.
No app workaround or decoder substitution was made.
