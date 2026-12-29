# Current-head Linux candidate

The Rust workspace built successfully from `0d16253b3ae63a789c367cdf2b9fb16e432d7489`
with `cargo build --locked --release --workspace` in the isolated
`release-head` Meshify slot. The resulting package contains all seven Linux
executables plus the legal files:

`/srv/meshify/.meshify-work/build/pilsner/release/current-0d16253b/pilsner-linux-x86_64-0.2.0-beta.3-0d16253b.tar.gz`

SHA-256: `5cf7f83623253ad217eeeab550c129510a0951f53d399472a16d75cdb2878d88`.

The candidate is executable-verified by `scripts/release_candidate.py`. It is
marked `publishable: false` because three parity rows and current native,
external-integration and commercial qualification records remain open. This
is a current build qualification artifact, not a new public release.
