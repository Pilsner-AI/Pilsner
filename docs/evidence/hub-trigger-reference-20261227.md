# Hub trigger reference: TRIGGER-2ADBC15466A4

Reference: Paseo 0.21.3, `public-docs/hub/triggers/index.md`. Local proof
uses disposable SQLite, the Rust Hub and daemon, the first-party CLI and
connector, and synthetic providers.

| Reference behavior | Direct evidence |
| --- | --- |
| Author a local trigger, validate and deploy it, invoke it, and recover the run | `tests/hub_authored_trigger_journey.py` validates before install, rejects a validation-only key, a foreign organization and a symlink, and preserves an exact revision across Hub restart. The first provider invocation uses revision 1 even after revision 2 is installed. An idempotent install and manual retry preserve the original IDs, with no extra invocation. `tests/hub_init_journey.py` separately drives the interactive GitHub, Slack and Discord starters in a PTY. |
| Save against the permitted daemon, workspace and agent settings | The authored journey refuses a sibling worker that has the workspace grant but has not advertised the agent. It requires a fresh catalog after Hub restart. [Named targets](hub-trigger-named-target-188.md), [the trigger form](hub-trigger-form-188.md) and [native settings](hub-trigger-native-20261227.md) cover exact daemon/path, stale options, named choices, online validation and offline edits with the same target. |
| Continue a conversation, steer busy work and restore archived workspaces | [Continuation](hub-trigger-continuation-20261226.md) covers signed conversation IDs and custom keys. [Mapped steering](hub-trigger-mapped-steering-188.md) and [native settings](hub-trigger-native-20261227.md) cover live Codex, Pi and OMP steering and a rejection with no later queued prompt. The existing `tests/hub_trigger_outputs_journey.py` restores an archived workspace before delivering a follow-up. |
| Select an event and filter senders, sources, connection and resources | [Signed event qualification](hub-trigger-qualification-20261225.md), `crates/hub/tests/github_filters.rs`, `crates/hub/tests/public_webhook.rs`, `crates/hub/tests/scheduling.rs` and `crates/hub/src/ingress/chat_tests.rs` cover signed admission, rejection, deduplication, provider and conversation boundaries, recurrence and webhook credentials. |
| Bind outputs to each arrival and expose opt-in integration tools | [Reply limits](hub-trigger-replies-20261227.md), [session links](hub-trigger-session-link-188.md) and [scoped chat tools](hub-trigger-chat-tools-20261227.md) cover execution affinity, required replies, separate channel-post receipts, stale capabilities and ambient authority remaining absent. |

New public or dashboard validated revisions carry their worker-catalog
requirement in the compiled revision. Existing saved revisions remain
compatible and are not rewritten. There is no schema migration.

The upstream claim of automatic Hub MCP preapproval across every provider
remains open. The local MCP path supports Codex, [Claude Code](hub-claude-243.md)
and capable ACP adapters;
Pi and OMP steering runs without Hub MCP, and implicit replies require
the connector opt-in. Multi-event triggers and advanced fields remain in
YAML. No real provider accounts or cross-binary hosted deployment were used.
The private PostgreSQL engine was not started for this pass.
