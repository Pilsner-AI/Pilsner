# Hub trigger continuation

Fresh trigger definitions default to `run.continuation: {mode: conversation}`.
Signed Slack and Discord intake identifies a thread using the connection,
account, channel and root thread. GitHub uses the connection, repository and
issue or pull request number; Linear uses the connection and issue ID. Events
without a conversation start a new agent. For explicitly grouped arrivals,
`{mode: key, key: 'ticket-${{ paseo.inputs.ticket }}'}` uses a declared string
input; `{mode: new}` starts fresh every time.

Hub serializes arrivals for the same key. A later run can reuse an available
session on the worker that completed the preceding run. A prompt-only revision
can reuse the session. A different workspace or agent configuration on the same
key is rejected, and organizations and triggers have separate key spaces.
Previously compiled definitions store `new` or `same_revision` as a scalar; Hub
preserves those values and their scope when it opens an existing database.

Removing the source worker's workspace grant or revoking the worker invalidates
its saved continuation affinity. A queued, unclaimed follow-up can then start
fresh on another eligible worker. Hub interrupts an already claimed execution
instead of reassigning it after an ambiguous local launch. The focused
`trigger_worker_reassignment` fixtures exercise this on both storage engines.

The connector can restore a scoped continuation's archived workspace. It
checks the workspace grant, original agent, provider settings, idle session,
and active Hub lease before restoring; a fresh launch cannot restore an
archived workspace. The `hub_trigger_outputs_journey.py` fixture archives the
workspace between two arrivals and verifies that the second uses the original
provider session and its own reply budget.

`ingress::chat_tests` sends signed synthetic Slack and Discord payloads. It
checks worker and reply affinity, duplicate delivery, thread and account
separation, and both the new default and the old `same_revision` mode.
`store::continuation_tests` exercises GitHub and Linear conversation IDs at the
verified-intake boundary, explicit key evaluation, ungrouped events, separate
organizations, rejection after changing a target or provider, prompt changes
across a restart, and persisted pre-change definitions. The PostgreSQL harness
uses a private container and a fresh database for each test.

`TRIGGER-2ADBC15466A4` remains open. Hub still queues follow-ups while a run is
active; the connector requires an idle provider session to resume. This does
not establish busy steering or the complete online provider selection and
save policy. See [Hub trigger reply limits](hub-trigger-replies-20261227.md)
for required and maximum reply counts.

Use the absolute `/srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run`
launcher with slot `wire180`, `PILSNER_OFFLINE=1`, `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, and `CARGO_INCREMENTAL=0`.

```bash
cargo fmt --all --check
cargo test --locked -j 6 -p pilsner-hub --lib
cargo test --locked -j 6 -p pilsner-hub --test public_triggers --test public_webhook --test scheduling
CARGO_BUILD_JOBS=6 python3 -B scripts/ci/hub_postgres.py
```
