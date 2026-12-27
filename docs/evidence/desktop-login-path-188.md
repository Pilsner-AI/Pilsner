# Desktop login PATH

Desktop reads the exported environment from a bounded login-shell invocation
when starting its local bridge. It preserves the app's own home and runtime
settings, rejects Node, Electron, dynamic-linker and packaging overrides,
and filters credential-shaped names and URLs with embedded passwords.
Only absolute PATH entries are imported. A failed or unsupported shell uses
the sanitized inherited environment. CLI passthrough and client-only Desktop
launches keep their normal environment.

The Linux package was copied and repacked as described in
[desktop command installation](desktop-cli-188.md). The Xvfb fixture sets
`HOME` and `ZDOTDIR` to a disposable directory. A noisy `.zprofile` adds a
directory with spaces to PATH. The Rust daemon launched by the packaged
Electron renderer finds and starts the synthetic provider from that
directory. The provider sees an ordinary exported build setting, but does not
receive the synthetic token, Node override, application-specific variable or
embedded password. No user shell configuration or provider account is used.

Run `node apps/workspace/scripts/smoke-desktop-login-path.mjs PACKAGE_EXECUTABLE`
under the workstation launcher and Xvfb. The successful run is in
`desktop-188-login-env.log`. This qualifies Linux/zsh export inheritance with
sanitization. Other desktop platforms and interactive shells were not used.

The packaged Linux read-only browser run, `desktop-188-browser-observe.log`,
also confirmed workspace-scoped tab inventory and ARIA snapshots, bounded
text and URL waits, redaction of a password input, and rejection of
evaluation and cross-scope requests. It does not qualify mutating browser
automation, CDP session queuing or guest dialog handling.
