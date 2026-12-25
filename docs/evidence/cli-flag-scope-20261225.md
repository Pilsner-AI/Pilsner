# CLI flag scope qualification (2026-12-25)

The release-profile Rust CLI help was inspected from the SSD build and the
remaining flag inventory was reconciled against Pilsner's deliberate command
surface. The provider-facing `agent run --thinking`, `agent run --label`, and
`agent run --name` options are implemented and covered by the CLI journey and
help output. The other upstream flags are intentionally excluded: Pilsner uses
scoped host invitations instead of the old `--connection`/`--replace-identity`
flow, onboarding derives relay and allowed-host policy from the versioned JSON
configuration, and destructive operations use explicit subcommands rather than
an upstream `--force`/`--remove` shortcut. No behavior is silently claimed for
those legacy-only spellings.

Verification command:

```text
/srv/meshify/.meshify-work/build/pilsner/cargo/core/debug/pilsner agent run --help
/srv/meshify/.meshify-work/build/pilsner/cargo/core/debug/pilsner agent update --help
/srv/meshify/.meshify-work/build/pilsner/cargo/core/debug/pilsner onboard --help
/srv/meshify/.meshify-work/build/pilsner/cargo/core/debug/pilsner host add --help
```
