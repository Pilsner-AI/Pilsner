# Packaged desktop browser snapshots across navigation

Compared Pilsner with Paseo 0.21.3 at
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1` for
`DESKTOP-640540382E8E`, `DESKTOP-A08A2E27CCF2`, and
`DESKTOP-B8B7F37B6FC8`. Pilsner retains opt-in automation limited to the
selected local guest.

The packaged test holds a real accessibility snapshot reply, reloads the
guest at the same URL, and releases the old reply. The
[desktop-228](desktop-228.md) package accepted that reply after navigation.
The updated package rejects the old reply and accepts a fresh snapshot.
It also refuses a concurrent snapshot for the same guest. The packaged
smoke continued to pass tab ownership, wait cancellation, dialog
handling, viewport capture, trusted click, and unsupported command
checks.

In Electron 44.12.2, the activated guest ran its beforeunload handler and
navigated without emitting a native dialog. The focused debugger test
confirms dismissal when Electron delivers a beforeunload dialog; the
packaged test does not qualify cancellation of the navigation.

The test package reuses desktop-228 and replaces only the main-process
browser module inside its ASAR. The desktop executable, renderer, and
Rust CLI are from the existing package. All 233 focused desktop and
protocol tests passed offline. Evidence is in
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop240/`:
`reload-baseline.log`, `packaged.log`, `unit-offline.log`, and
`package.sha256`. No package was published.
