# Hub trigger reply limits

An explicit `run.outputs` reply policy is saved with each admitted run. Its
destination comes from verified event intake. A required reply without a
destination rejects the run before any worker can start it. The `reply` tool
queues delivery with a stable receipt; retrying the same request does not
take another slot. `finish_execution` requires an actual delivery receipt for
required replies. A worker cannot report success before that tool has finished
the execution. Legacy `run.reply: true` retains its terminal status message.

The connector supplies the MCP endpoint to the local provider at startup. It
does not include credentials in the prompt, command arguments, connector run
journal, agent description, or timeline. A follow-up can reuse the session
but must identify the active execution, and its reply budget starts fresh.
The first run's execution ID and a separate conversation's capability both
fail against the follow-up. Sender retries preserve the delivery identifier;
an uncertain response cannot satisfy a required reply.

`tests/hub_trigger_outputs_journey.py` exercises the real CLI, Hub, connector,
daemon, a synthetic ACP provider, signed synthetic GitHub events, and a
loopback receiver. It observes two deliveries from one continuing session,
rejects an extra reply on both arrivals, and checks the activity and timeline
outputs for credential exposure. `replies::tests` also checks missing
destinations, duplicate calls, changed retry content, cross-execution rejection,
and required completion on SQLite and PostgreSQL.

The pinned Hub compiler at `8f090525dd0337d8de7155708d8340fd9be2c529`
adds an unlimited optional native reply when an explicit optional limit
targets a different service. The fixture enforces a Slack limit only on Slack:
the corresponding GitHub arrival sends two replies and may finish before they
are delivered. The `reply` argument is `content`, as in the pinned tool.

Use the absolute `/srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run`
launcher with slot `wire180`, `PILSNER_OFFLINE=1`, `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, and `CARGO_INCREMENTAL=0`.

```bash
cargo fmt --all --check
cargo build --locked -j 6 -p pilsner-hub -p pilsner-cli -p pilsner-hub-connector -p pilsner-terminal-worker
cargo test --locked -j 6 -p pilsner-hub --lib replies::tests
python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
CARGO_BUILD_JOBS=6 python3 -B scripts/ci/hub_postgres.py
```

The overview remains open. The new tools are opt-in via `run.outputs`; the
fixture does not qualify every provider, automatic unarchiving, busy steering,
live external delivery, or the connected-daemon validation policy.
