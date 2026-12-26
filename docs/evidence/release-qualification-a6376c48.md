# Current Linux release qualification

Commit `a6376c48be07fadf41d92352cdcca77f3dbee2fb` was built with the pinned
Rust toolchain into Meshify storage at
`/srv/meshify/.meshify-work/build/pilsner/cargo/releasea608/release`.

Passed checks:

- `scripts/release_candidate_test.py`
- `tests/host_journey.py`
- `tests/daemon_restart_journey.py`
- `cargo fmt --all --check`
- `scripts/ci/test_download_archive.py`

The Linux archive is a candidate only. Production publication remains blocked
by the parity ledger and by missing current-commit native, external-integration,
and commercial qualification records. Windows, macOS, iOS, ARM64, customer IdP
and live billing evidence are not claimed by this record.
