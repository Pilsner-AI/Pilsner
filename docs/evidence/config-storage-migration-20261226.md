# Configuration and state migration qualification

Current Rust configuration surfaces passed focused offline tests. Speech
settings covered the four daemon speech settings cases, including selected
loopback backends, endpoint-bound credentials, advanced origin/site
separation, real local processes, and configured provider views. Workspace
configuration passed nine tests covering Pilsner-over-Paseo precedence,
explicit conflicts, malformed selected files, symlink/special-file refusal,
raw round trips, legacy migration without editing the source, exact
fractional-millisecond revisions, concurrent writers, and no-clobber edits.

Evidence: `config-speech-tests.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/parity-config-165/`.
These tests qualify the current configuration and migration implementations;
they do not claim the public documentation's full environment-variable matrix.
