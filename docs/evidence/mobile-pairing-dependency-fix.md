# Android pairing dependency repair

The prior Android pairing attempt failed before app execution because Metro
could not resolve `@getpaseo/highlight`: the package source and symlink were
present, but `packages/highlight/dist/index.js` was absent. In the guarded
SSD slot, running

```
PILSNER_OFFLINE=1 scripts/meshify-run desktop243 bash -c   "cd apps/workspace && npm run build:highlight"
```

completed successfully and created the missing artifact. The symlinked
workspace package then contained `dist/index.js`, and a fresh Metro start
reported `packager-status:running` with no highlight resolution error.

A current-source Android launch could not be completed in this follow-up
because the previously running Pilsner243 emulator had exited before the
retry (`adb: device emulator-5700 not found`). Therefore this repair
qualifies the dependency blocker only; it does not claim pairing or device
behavior. No source workaround was added and no package was published.

A guarded AVD relaunch was attempted from the SSD SDK with
`emulator -avd Pilsner243 -port 5700`. The SDK refused the launch because
the existing Pilsner243 emulator process still owned that AVD:
`FATAL: Running multiple emulators with the same AVD is an experimental
feature. Please use -read-only`. The launcher-isolated ADB namespace then
reported no `emulator-5700` device. Pair-device was therefore not run.

## Current-source Android follow-up

A new SSD-backed AVD, Pilsner244, booted Android 16. The only installed
Pilsner application was `app.pilsner.mobile.debug`, using the existing
native development APK with JavaScript from checkout `d569efbf`.
The pairing screen, test, and daemon pairing implementation matched
`1599a062` for the files checked. This is a current-source JavaScript
run, not a new native APK build.

The full Metro entry point exposed one more missing artifact:
`packages/expo-two-way-audio/build/index.js`. Running
`npm run build --workspace=@getpaseo/expo-two-way-audio` from
`apps/workspace` in the offline slot and restarting Metro after the
build resolved it. The device loaded the resulting 5,678-module Android
bundle.

On a password connection to a disposable Rust host, Settings > Host >
Devices > Pair a device > Relay directed the user to Pilsner Desktop.
The guarded `pair-device/android.mjs --expect-owner-guidance` assertion
passed: Enable relay, Create invitation, and Pairing QR code were absent.
This validates the Android password-session restriction; the owner-side
QR geometry and camera redemption paths remain unqualified.

Artifacts are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop244/`:
`apk.log`, `launch.log`, `audio-build.log`, `metro-ready.log`,
and `pair-device.log`. No production service or APK was changed.
