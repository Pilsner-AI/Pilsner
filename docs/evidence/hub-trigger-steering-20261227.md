# Hub active turn steering

The connector can steer an active Codex turn when both arrivals have a trigger
MCP session and the same scoped continuation. Hub permits at most one active
follow-up per leased parent. The follow-up stays on the same worker and agent,
has its own lease and reply budget, and cannot extend the parent's deadline.
Attachments, idle-limited follow-ups, other providers, and configurations
without trigger MCP continue through the existing idle queue.

The shared MCP endpoint accepts simultaneous executions. `reply` and
`finish_execution` recheck the tool's explicit execution ID against the live
lease, worker, workspace, and agent. The connector can report a finished
follow-up while the primary turn keeps running. If a follow-up waits on a
provider outcome instead, the connector correlates it to the exact queued
message and its provider turn. Reclaim keeps the same run ID and delivery key,
rotates its lease, and cannot give the in-flight work to another worker.

The SQLite and PostgreSQL steering fixtures check the concurrency limit,
distinct leases, independent finish, stale proofs, cross-worker rejection,
and recovery after reopening the database. The loopback fixture uses the
actual connector and daemon with a synthetic Codex app-server, confirms one
native `turn/steer`, and observes the follow-up finish and deliver first.
The recovery variant terminates the connector after the daemon accepted the
steering prompt, removes the synthetic journal acknowledgement, expires the
fixture lease, and resumes using the same key without a repeated `turn/steer`.
The existing ACP fixture also exercises idle continuation and archive restore.

Use the workstation launcher with `PILSNER_OFFLINE=1`, slot `wire180`, and
the Cargo profile flags from the continuation evidence:

```bash
cargo test --locked -j 6 -p pilsner-hub -p pilsner-hub-connector --lib
cargo build --locked -j 6 -p pilsner-hub -p pilsner-hub-connector
python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --steering
python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --steering-recovery
python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```

The overview stays open for steering without explicit reply tools, other
providers, interactive agent selection, and cases that require integration
accounts. The fixtures used no external services.
