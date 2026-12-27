# Android camera pairing and native key input

The isolated Android 16 x86_64 foldable used the [mobile-184](mobile-184.md)
development APK, SHA-256
`754c10f90bf659de21533e56b085f4e69f092450037660b4a2a4ef17de13ee6e`.
A new Rust owner generated a disposable read-only invitation to a
loopback Rust relay. The emulator advertised and accepted a programmable
`imagefile` back camera. Android granted camera permission through its
normal UI and CameraService reported the app owned camera 10 and received
frames. Padded and square invitation frames were tried in the production
scanner. Neither produced a successful live decode. No physical scan,
owner-side QR geometry, or iOS result is claimed.

The same disposable invitation entered through the clipboard fixture did
reach production native review. The review showed the expected server ID
and loopback relay origin. Native key events typed `xy` in the Device name
field; Ctrl+A followed by letter key events replaced it with exactly
`fixture`. Confirm pairing created the registration and View agents
loaded the mock conversation through the Rust relay. The fixture app was
uninstalled afterward. This verifies Android key dispatch and a native
text-control shortcut, not iOS key claiming or the full app-level
shortcut routing matrix.

The six focused routing tests passed. The scanner callback suite could not
be qualified in this run with the reused test dependencies. See the
distinct still-image decode and prior redemption in [mobile-190](mobile-190.md).

Artifacts are at
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile231/`:
`camera-service.log`, `camera-square.xml`, `native-camera.xml`,
`named-approval.xml`, `joined.xml`, and `paired-agents.xml`.

## Camera frame calibration and callback follow-up

A second fresh AVD fed a 640 x 480 camera frame with four color markers
and a 308 x 308 QR. Android opened the camera without a second permission
request. The on-screen preview retained the red and blue left markers but
lost the green and yellow right markers; it clipped the centered QR at
the right edge. Moving an integer-scaled 231 x 231 code left kept more of
the code in view. Independent ZXing decoded the exact invitation from
that source PNG, but found zero codes in the actual captured preview.
A shorter non-invitation QR also did not produce a scan result. The
bundled Expo Camera is configured for QR and uses the local ML Kit
barcode detector. These observations show a fixture feed or preview
problem; they do not identify an app decoding defect.

With both test dependencies using the same React instance and Android
view styles stubbed in the DOM test runner, all seven production
paired-host scanner callback tests passed. They exercise a valid
invitation, invalid inputs, duplicate and late frame callbacks, permission
and mount errors, and separate explicit confirmation. These tests did
not substitute a camera decode. The real native approval and relay
connection remain the separate clipboard-backed checks recorded above.

Calibration artifacts:
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile231-calibration/`
(`preview-color-map-live.txt`, `offset-preview-map.txt`,
`independent-decode.log`, `control-live-ready.xml`,
`callback-unified-react.log`).
