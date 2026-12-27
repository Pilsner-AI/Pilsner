# Linux candidate package, 2026-12-27 (current main)

The current main commit `2bdb61eda1cb880b55a6e099bf8eaaf7b4e6ac0a` was
packaged from the verified Rust release binaries. The SSD-backed package
verifier passed executable, legal-file, archive and checksum checks.

- Archive: `/srv/meshify-work/build/pilsner/release/pilsner-linux-x86_64-0.2.0-beta.3-2bdb61ed.tar.gz`
- SHA-256: `87d90136a7c0368dbf4b98cbbd14de66daf720ebe026c975f77bb967ad906778`
- Parity at packaging: 1,549 verified, 115 excluded, 5 inventoried.
- Rust tests, strict Clippy, app typecheck and reproducible package tests pass
  for the candidate line. All package and temporary paths remain on Meshify.

The production verifier still refuses stable publication while five parity rows
and current-commit native, external-integration and commercial records remain
incomplete.
