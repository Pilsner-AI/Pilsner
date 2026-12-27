# Android fold and resume

A disposable Pixel 9 Pro Fold AVD, `PilsnerFold185`, ran the full Android 16
x86_64 development APK recorded in [mobile-184](mobile-184.md). The app
connected by password through ADB reverse to the isolated Rust host and
opened a synthetic agent in an existing workspace.

The SDK runner observed wide workspace tabs with the device OPENED.
After pressing Home, switching to CLOSED, and immediately resuming the
same activity, it observed the compact tab switcher instead of the wide
tabs. It repeated Home and resume in OPENED and observed the wide tabs
again. The process ID stayed the same across both transitions.

The closed outer display was 1080 x 2424. It initially stayed behind
Android's lock screen after resuming. The guarded SDK path starts the
existing activity first, then wakes the new display and dismisses the
fixture's keyguard so it can read the application bounds without
force-stopping the app.

The run log and accessibility captures are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-184`:
`fold-wake.log`, `fold-postures.log`, and
`fold/{CLOSED,OPENED}.json`. This qualifies the emulator posture
transition, not a physical foldable or iOS.
