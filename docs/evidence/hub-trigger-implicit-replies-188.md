# Default conversation replies for opted-in Hub connectors

A signed event with a verified thread or issue receives the optional
`reply` capability even when the trigger does not declare `run.outputs`.
The connector opts in with `--implicit-replies` for its locally granted
providers that support the Hub MCP transport. Older connectors still claim
the run without the capability. The agent may complete normally without
calling `finish_execution`; explicit output rules retain their previous
delivery and completion requirements, as does legacy `run.reply: true`.

The SQLite and isolated PostgreSQL fixtures verify the default tool is
absent for a mismatched event service, wrong connection claims receive
nothing, the right claim retains the exact signed reply destination, and
the token cannot reply for another or already-settled execution. The real
connector with a synthetic ACP provider delivered two replies using the
default capability and continued the same session with no explicit
`finish_execution` call. Neither fixture contacts a real integration.

Use slot `wire180` and the workstation launcher with `PILSNER_OFFLINE=1`:
`python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --implicit-replies`.
Logs: `hub-188-implicit-sqlite.log`, `hub-188-implicit-postgres.log`,
`hub-188-implicit-connector.log`, and `hub-188-implicit-regression.log`.
