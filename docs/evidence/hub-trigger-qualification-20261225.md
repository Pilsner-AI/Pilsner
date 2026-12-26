# Hub trigger qualification (2026-12-25)

## 2026-12-26 signed event fixtures

`crates/hub/src/ingress.rs` checks signed payloads, timestamp rejection,
deduplication and Linear scope entry versus an in-scope edit. A redelivery
after reopening the database preserves the assignment and scope receipts.
`crates/hub/src/ingress/chat_tests.rs` exercises Slack and Discord follow-ups,
bot and actor filtering, separate accounts, channel and thread boundaries,
worker affinity and seven reply destinations. See `hub-linear-scope-153.log`
and `hub-chat-153-postgres-final.log` (34 cases on schema 22).

The browser tests in `crates/hub/tests/reply-browser.mjs` use a loopback
receiver with an uncertain delivery. An operator can explicitly retry or
confirm delivery; stale and read-only actions fail. See
`hub-reply-reconcile-153-browser.log` and `hub-reply-reconcile-153-regression.log`.
These runs establish local event processing and recovery, not vendor account
setup, Discord gateway operation or Internet delivery.

## Historical scope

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
