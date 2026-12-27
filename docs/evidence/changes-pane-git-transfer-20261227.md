# Changes Git transfer qualification

This qualification covers the Rust host's guarded branch transfer path.

## Verified

- `cargo test --locked -p pilsner-workspaces remote_sync -- --nocapture`: 6 tests passed.
- `cargo clippy --locked -p pilsner-workspaces -p pilsner-forge -p pilsner-daemon --all-targets -- -D warnings`: passed.
- Rust-host browser focus (`Changes offers Push` and `Changes pushes and pulls`): 2 tests passed.
- `python3 -B tests/checkout_remote_journey.py target/debug/pilsner`: passed
  exact push/pull, trust refusal, divergence refusal, local-edit preservation
  and lost-reply replay.
- The focused cases verified first push/upstream recording and push/pull against a sole remote named `doras-mono`.
- Transfer preparation rejects unsafe effective Git configuration; the Rust browser fixture uses an explicit isolated local-config mode while the production daemon preserves this refusal boundary.

## Qualification note

The 69-case Changes browser suite reached 66 passing cases in two long runs, with one existing timing-sensitive base-label case failing on each run at a different test position. The focused transfer cases passed independently and are the evidence for this change; the full Changes parity row remains open until that unrelated suite flake is resolved.
