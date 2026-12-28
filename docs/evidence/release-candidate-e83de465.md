# Current-head Linux candidate

This record is superseded by the `0d16253b` candidate after the daemon
Clippy fix and Android qualification integration. It remains as the prior
candidate's evidence for reproducibility.

The Rust workspace built successfully from `e83de46564890f14fcaadbd356ad75b61beab007`
with `cargo build --locked --release --workspace` in the isolated
`release-head` Meshify slot. The resulting package contains all seven Linux
executables plus the legal files:

`/srv/meshify/.meshify-work/build/pilsner/release/current-e83de465/pilsner-linux-x86_64-0.2.0-beta.3-e83de465.tar.gz`

SHA-256: `be5e266a7b8c3647c998362a3a3e2a7f441c9e9e3bcf55ae0e4b89fca1aed589`.

The candidate is reproducible and executable-verified by
`scripts/release_candidate.py`. It is intentionally marked `publishable: false`
because four parity rows and current native, external-integration and
commercial qualification records remain open. This is a current build
qualification artifact, not a new public release.
