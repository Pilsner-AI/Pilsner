# CLI parity qualification

The implemented CLI and flag rows in `docs/parity.json` are covered by the
guarded Community export check. The check rebuilt the independent Rust
workspace and ran 142 offline journeys, including daemon lifecycle, Hub,
permissions, worktrees, workspaces, agent lifecycle, imports, runs, logs,
usage, schedules, terminals and MCP journeys. The export was generated from
the fixed source tree and passed its checksum and clean-tree checks.

The source evidence is `/srv/meshify/.meshify-work/build/pilsner/evidence/community-export-151-20261224.json`.
Rows promoted by this record all retain their source implementation and
journey references in the ledger; no unsupported command or option was added
to the verified set.
