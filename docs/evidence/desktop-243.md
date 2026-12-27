# Desktop parity follow-up

The isolated Electron 44.12.2 Pilsner package was reused from the prior
desktop qualification. Its executable and bundled Rust CLI hashes are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop243/package.sha256`.

The focused current-source suites for browser automation, browser webviews,
and editor targets passed offline: 12 test files and 199 tests. This
covers the scoped browser snapshot, wait, viewport, click, ownership and
dialog behavior already documented in desktop-240/241, plus webview
registry/window behavior and editor target discovery/runtime.

No new browser command was enabled. Full-page capture, arbitrary evaluation,
typing/navigation/upload and other commands outside the documented Pilsner
allowlist remain refused.

The guarded Android pairing attempt used only `app.pilsner.mobile.debug`.
The native APK was installed, but the current checkout could not bundle
Metro because the isolated dependency cache lacked
`@getpaseo/highlight`; no pairing behavior is claimed from that failed
bundle. Existing mobile-231/mobile-242 evidence remains the authority for
the camera and pairing limits. No iOS or publication was involved.
