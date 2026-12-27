# Steering a mapped Hub trigger while its agent is busy

A follow-up can steer the active Codex turn only when both trigger
revisions have the same target, agent settings and continuation key.
For a mapped directory, the worker identity and exact workspace path must
still appear in that worker's current grant and catalog. The connector
rechecks the local path and agent, refreshes the active worker report,
and rejects a child whose expected path differs from the parent.

The SQLite and isolated PostgreSQL cases deny a peer connector and a
changed directory. They verify that a match receives a separate lease on
the original agent with the same deadline and tool session. The scoped
connector fixture issues one real native `turn/steer` with the selected
named agent configuration and confirms the follow-up delivers before the
parent. The full Hub library suite passed 89 tests; 16 were marked for a
separate PostgreSQL fixture.

Use the workstation launcher with `PILSNER_OFFLINE=1`, slot `wire180`,
and run
`python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --mapped-steering`.
Logs: `hub-188-mapped-steering-sqlite.log`,
`hub-188-mapped-steering-postgres.log` and
`hub-188-mapped-steering-connector.log`. This does not cover active
steering on providers without native turn steering support.
