# Changes pane named Git remote

The pinned Paseo 0.21.3 Changes scenario exercises a branch following a
remote whose name is not `origin`. Pilsner now offers push and
fast-forward pull for a sole safe-named remote when the same registered
workspace, forge-host, URL and operation authorization checks pass.
It records the exact named tracking ref. An ambiguous remote set, a
different push URL, and diverged history remain refused. Existing
`origin` selection and first-push behavior are preserved.

Two focused Chromium scenarios passed with the existing web-220 export
and a freshly built Rust host: first push on `origin`, and push and pull
on `doras-mono`. Both transferred only to a disposable bare repository.
The browser fixture rewrote only its authorized synthetic HTTPS URL to
the local bare repository inside the guarded offline slot.

Six transfer tests and ten checkout-facts tests passed. They also check
that the named route rejects multiple remotes, push overrides and a
non-fast-forward pull. The legacy automatic merge of divergent histories
and the two pinned parent or sibling file visibility checks remain
outside Rust's authorized behavior.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/changes230/`:
`browser-final.json`, `browser-final.log`, `workspaces-final.log`,
`facts-final.log`, and `host-build-status.log`.
