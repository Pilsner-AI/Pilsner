# Android Add project sheet qualification

The guarded `mob182` slot ran the `Pilsner182` Android 16 x86_64
emulator at 1080 x 2400, density 420, against an isolated Rust host over
ADB reverse. The installed development APK was `app.pilsner.mobile.debug`,
SHA-256 `a18f258cecdac639faf2fe31995ff801eb61dd32c0bc92cb72260263b9bf2aad`.
It was an existing APK, so these results do not qualify a build of this
source revision.

- With three-button navigation selected, Android reported the navigation
  bar at y=2274 through 2400. The Add project footer settled at y=2243
  with the keyboard closed and y=1485 with it open. The final capture and
  check passed across 34 decoded frames, 32 with a visible footer, with
  zero overlap or overshoot frames at 4 px tolerance. As a negative
  control, the same checker rejected the same recording with a synthetic
  200 px navigation bar, reporting 21 frames below the resulting limit.
- The first run passed the frame-count check across 97 frames. Two
  reruns initially looked inconclusive because Android skips repeated
  frames at rest. Using decoded buffer durations to identify settled
  states recovered both reruns (20 and 24 frames) without resampling
  the recording or skipping any captured frame when checking violations.
  The GStreamer path was tested; FFmpeg was unavailable.
- Settings > Host > Devices > Pair a device > Relay was reachable, but
  the installed APK asked to update the host and displayed no QR
  even though a local relay was running. This does not establish a
  regression on the current source. Pairing stays open.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-182/batch2`.
See `sheet-footer-keyboard.mp4`, `sheet-footer-duration.log`,
`sheet-footer-negative.log`, `pair-device.log`, and `pair-result.xml`.
The emulator only exposed the DEFAULT posture. No fold test, physical
device, iOS, QR scan, clipboard, native Markdown, or usage drag was qualified.
