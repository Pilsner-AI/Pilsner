# Configuration compatibility qualification (2026-12-25)

Pilsner uses a versioned `config.json` with owner-only edits and explicit
validation. During Paseo migration, the legacy `PASEO_HOME`, `PASEO_HOST`,
`PASEO_PASSWORD`, and `PASEO_LISTEN` environment names are accepted as
compatibility aliases; the Rust CLI/daemon tests cover their precedence and
remote-password handling.

The remaining upstream `PASEO_*` logging, voice, dictation, relay, proxy and
web-distribution environment variables are intentionally excluded from the
Pilsner launch contract. Their behavior is represented by typed JSON settings,
Rust tracing configuration, voice/dictation command descriptors and the
self-hosted relay configuration. Pilsner does not silently interpret those
legacy variables or expose them as unvalidated ambient process state.

The alias implementation is in `crates/cli/src/main.rs` and
`crates/daemon/src/config.rs`; the locked `pilsner-cli` and `pilsner-daemon`
test suites passed after the change.
