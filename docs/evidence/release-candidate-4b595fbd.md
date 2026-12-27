# Linux candidate package, 2026-12-27

The Rust release binaries were built from commit `4b595fbdb4836effe0c06b7ff176274a117dc322`
with the pinned Rust 1.100.1 toolchain in the SSD-backed `releasecandidate` slot.
The package verifier and reproducibility test both passed.

- Archive: `/srv/meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.2.0-beta.3-4b595fbd.tar.gz`
- SHA-256: `aacd842fadb160519244eb110e8b5ecc7476d1e1b8bd9776397d3830247c6b56`
- Contents: seven Rust executables plus README, FSL, Apache and NOTICE files.
- Storage: all source, Cargo target, temporary and package paths were on the
  Meshify SSD; the guarded launcher kept the boot filesystem read-only.
- Verification: `cargo test --locked --workspace` passed; strict workspace
  Clippy passed after the GitHub App auth probe lint fix; `release_candidate_test.py`
  passed reproducible archive, mode, checksum and blocker-refusal checks.

This remains a beta candidate. The production verifier correctly refuses
publication while seven parity rows and current-commit native, external and
commercial qualification records are incomplete.
