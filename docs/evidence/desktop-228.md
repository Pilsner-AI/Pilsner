# Packaged desktop guest teardown

The reference was Paseo 0.21.3 at
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`. Its browser automation IPC
supports a wider command catalog and dismisses a native beforeunload dialog
when Electron emits one. Pilsner preserves its opt-in limits for selected
local guests: tab inventory, snapshot, bounded waits, viewport capture and
trusted clicks. Full-page capture and arbitrary script execution remain
unsupported.

An isolated Electron 44.12.2 package from [desktop-220](desktop-220.md)
was repacked with only the main-process browser registration change. The
existing renderer, native binary and CLI were retained. The original
package allowed an explicitly unregistered guest to recover its old
selection and take a snapshot as soon as the guest was registered again.
The repack required a fresh selection. It also refused a sibling
registered window's attempt to inspect, attach or unregister the owning
window's guest. Removing the guest canceled an admitted wait and removed
its inventory entry. Switching away from a workspace still canceled its
wait; returning restored its active browser normally.

The packaged fixture repeated alert acceptance, confirm dismissal and
prompt cancellation. The activated beforeunload handler ran, its loopback
beacon arrived, and Electron navigated without emitting a dialog. The
focused debugger test confirmed that a native beforeunload event, when
delivered, is dismissed without leaving the debugger attached. This does
not qualify cancellation of the packaged guest navigation.

All 165 focused browser automation and webview tests passed offline.
Evidence is in
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop228/`:
`baseline.log`, `lifecycle-before.log`, `lifecycle-after.log`,
`unit-offline.log`, and `package.sha256`. No package was published.
