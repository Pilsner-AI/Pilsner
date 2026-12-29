# Android QR invitation routing

The welcome scanner accepted legacy connection links but silently ignored
the `pilsner-invite-v1.` format that the current host issues. It now
routes a correctly shaped native invitation to Relay access for review,
using the same bounds and format check as the scanner within Relay access.
It does not redeem a code until the user names the device and confirms.

On the guarded Pilsner245 Android 16 AVD, the existing
`app.pilsner.mobile.debug` APK loaded a Metro bundle with this fix.
A malformed invitation with a recognizable prefix reached the native
review handler and showed a refusal. The live camera then read a valid
new invitation issued by a disposable Rust owner. Review showed the
expected server ID and loopback relay. Entering a device name and
tapping Confirm pairing created the registration. View agents reached
the paired reader and displayed an empty agent list on this host.
The emulator used a camera image feed; no clipboard or direct
injection into the JavaScript scan handler was used.

The app-configured Vitest run passed 13 tests across the scan model and
native Relay access suites. They include duplicate and malformed scan
handling and confirm that a welcome scan opens review before joining.
Native owner QR tile geometry and the iOS composer scenario were not
exercised. No iOS toolchain is available in this Linux slot.

Logs and snapshots under
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile245/routing/`:
`metro-fixed.log`, `camera-logcat.log`, `control-result.xml`,
`valid-result.xml`, `paired-result.xml`, `paired-agents.xml`, and
`app-tests.log`. Disposable QR materials remain local.
