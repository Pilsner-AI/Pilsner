# Changes Git transfer qualification

This qualification covers the Rust host's guarded branch transfer path.

## Verified

- `cargo test --locked -p pilsner-workspaces remote_sync -- --nocapture`: 6 tests passed.
- `cargo clippy --locked -p pilsner-workspaces -p pilsner-forge -p pilsner-daemon --all-targets -- -D warnings`: passed.
- Rust-host browser focus (`Changes offers Push` and `Changes pushes and pulls`): 2 tests passed.
- The focused cases verified first push/upstream recording and push/pull against a sole remote named `doras-mono`.
- Transfer preparation now ignores global Git config after the restricted transport removes it, while still rejecting unsafe checkout-local settings.

## Qualification note

The 69-case Changes browser suite reached 66 passing cases in two long runs, with one existing timing-sensitive base-label case failing on each run at a different test position. The focused transfer cases passed independently and are the evidence for this change; the full Changes parity row remains open until that unrelated suite flake is resolved.
