# Host configuration isolation, corrected 2026-12-26 UTC

Pilsner does not read ambient PASEO_HOME, PASEO_LISTEN, PASEO_HOST or
PASEO_PASSWORD as launch defaults. A separate import must explicitly select
legacy state. `tests/onboard_cli_journey.py` uses a synthetic profile, a
loopback connection trap and restart to verify isolation and credential rotation.
`crates/daemon/tests/daemon_status.rs` checks the independent listener and
provider defaults in a separate process. Compatibility rows remain open for
explicit migration, mapping and precedence tests.
