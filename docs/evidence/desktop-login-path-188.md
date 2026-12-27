# Desktop login PATH

Desktop reads PATH from a bounded sandbox fixture login-shell invocation
when starting its local bridge. Only absolute PATH entries are added to the
native child environment; shell output and unrelated variables are not
imported. A failed or unsupported shell leaves the inherited environment in
place. CLI passthrough and client-only Desktop launches keep their normal
environment.

The Linux package was copied and repacked as described in
[desktop command installation](desktop-cli-188.md). The Xvfb fixture sets
`HOME` and `ZDOTDIR` to a disposable directory. A noisy `.zprofile` adds a
directory with spaces to PATH. The Rust daemon launched by the packaged
Electron renderer finds and starts the synthetic provider from that
directory. The provider confirms another shell variable did not cross the
bridge. No user shell configuration or provider account is used.

Run `node apps/workspace/scripts/smoke-desktop-login-path.mjs PACKAGE_EXECUTABLE`
under the workstation launcher and Xvfb. The successful run is in
`desktop-188-login-path.log`. This qualifies Linux/zsh PATH capture only,
not the upstream broad environment inheritance across shells and platforms.

The packaged Linux read-only browser run, `desktop-188-browser-observe.log`,
also confirmed workspace-scoped tab inventory and ARIA snapshots, bounded
text and URL waits, redaction of a password input, and rejection of
evaluation and cross-scope requests. It does not qualify mutating browser
automation, CDP session queuing or guest dialog handling.
