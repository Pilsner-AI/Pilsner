# Legacy ownership and status recovery

The pinned backfill in Paseo 0.21.3 resolves unstamped records to the
oldest exact checkout or deepest enclosing workspace. The former importer
treated two active registrations at one path as ambiguous and created a
third, archived recovery row. It could also assign a live legacy agent to
an archived record. Explicit workspace IDs still take precedence.

The Rust regression builds a synthetic source with out-of-order registrations,
an archived predecessor, nested paths and a similarly named sibling. It
checks that an unrelated home descendant does not inherit a home project,
no source bytes change, no project directory is created and an identical
retry returns the existing import. All 15 ordinary migration checks passed
before the additional focused regression. The focused case and strict Clippy
passed in `legacy-ownership-231.log`; the earlier run is `migration-230.log`.

The browser regression now invokes the Rust import command twice against a
temporary JSON profile before opening the newly imported host. The old agent
was closed and present only in the original tab. Both original workspaces
and a third one created in Chromium were done without a running indicator.
The live restart case also passed. See `legacy-browser-230.log`, two passes
without a skip, and `legacy-types-231.log`. No real Paseo home was opened.
