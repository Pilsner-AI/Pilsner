# Checkout discard in Changes

Rust already handled discard requests with a recoverable Git stash and a
durable receipt. Reporting its capability makes Revert available in the
browser. The test fixture now seeds the current Changes preference key.

The discard wire journey passed. In Chromium, folder and file revert,
untracked file discard, display of a rejected revert, and the compact
saved-preference case passed. The staged rename case still leaves its
destination on screen, and the full Changes pane spec remains open.
See `discard-wire.log` and `discard-browser.json` in
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
