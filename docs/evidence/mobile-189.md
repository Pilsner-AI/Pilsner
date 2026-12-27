# Android Usage drag

The current Android 16 x86_64 development APK in [mobile-184](mobile-184.md)
opened the real compact Usage sheet against an isolated Rust host. The host
provided two local fixture reports, Fixture Alpha and Fixture Beta. No
account credentials or usage service were used.

The SDK runner held the first card by its native drag handle, moved it
within its slot, and released it. It captured a visible change during
the gesture and verified that both cards stayed in their original order
after release. While a subsequent body swipe was still held, the sheet
handle moved down 390 px, from y=840 to y=1230. The sheet settled back
to y=840 after release.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/mobile-187`:
`usage-final.log`, `usage-fixture.json`, and the native screenshots
and accessibility snapshots in `usage/`. This is the same-slot
gesture check. The separate old-order video check for crossing slots
was not run.
