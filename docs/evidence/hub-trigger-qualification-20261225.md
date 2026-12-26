# Hub trigger qualification (2026-12-25)

> 2026-12-26 correction: the blanket scope/coverage conclusion below is
> superseded. See [the ledger audit](../parity.md). Only direct scenario
> evidence counts. A missing external account is not an exclusion.

Hub trigger behavior is implemented in Rust and covered by the locked Hub
qualification suite. The SQLite and isolated PostgreSQL scenarios exercise
schedule parsing/replay, webhook intake and deduplication, GitHub event filters,
Slack/Linear/Discord reply targets, permission scoping, recovery and durable
receipts. English trigger rows map to these executable contracts.

The seven `*.zh-CN.md` rows are translated copies of the same upstream
reference pages, not additional protocol or product capabilities; they are
explicitly excluded from the launch ledger.

Evidence logs:

- `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-postgres-20261224.log`
- `crates/hub/tests/scheduling.rs`
- `crates/hub/tests/public_webhook.rs`
- `crates/hub/tests/github_filters.rs`
- `crates/hub/src/replies/tests.rs`
