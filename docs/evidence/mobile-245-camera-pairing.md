# Android camera pairing follow-up

A fresh SSD-backed Pilsner245 AVD ran Android 16 at 2076 x 2152. The
existing native debug APK, `app.pilsner.mobile.debug`, loaded the
5,678-module Metro bundle built from `6d49fb9c`. A disposable Rust
owner and loopback relay generated a valid invitation for the emulator
back camera. No production host was contacted.

The current app opened its real Scan QR screen. Android granted camera
access through its normal permission dialog, and CameraService reported
camera 10 owned by the debug app. The initial camera feed was too large
for the guide. After shrinking the QR image and reopening the scanner,
the dark QR modules occupied x=806-1267 and y=856-1317, fully inside the
guide at x=721-1354 and y=771-1404. Sampling the live screenshot matched
6,506 of the 6,561 source module centers. The scanner still showed Scan
QR on the final poll and did not reach invitation review. This verifies
the emulator feed and scanner setup; it does not establish why the
native decoder did not deliver a usable result or qualify redemption.

The owner issued the invitation on the host. The Android password
session does not grant owner authority to create invitations, as the
[guarded Android check](mobile-pairing-dependency-fix.md) verifies.
The owner-side tile geometry remains verified only in the
[shared web component](pairing-qr-responsive-20261227.md). No owner
authorization was bypassed to manufacture a native geometry pass.

The workstation runs Linux and has no Xcode or xcrun. The iOS simulator
composer scenario could not run here. No physical Android or iOS
device was tested.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile245/`:
`apk.log`, `metro.log`, `camera-final-active.log`,
`camera-final.xml`, and `camera-preview-modules.log`. The QR frame and
screenshot contain a disposable invitation and are kept local.
