# Native provider settings on Hub triggers

The deployed trigger can specify Codex `options.plan_mode` and
`options.service_tier`. The connector only advertises the intersection of
the daemon's model controls and its locally granted configuration:
`--allow-plan-mode PROVIDER` and
`--allow-service-tier PROVIDER=TIER`. Unknown fields or unavailable values
are rejected by Hub validation before saving. A fresh catalog for the
same worker, workspace, grant, provider and model is required to claim a
job with native options. The connector and daemon validate the options again
at launch. The connector compares the saved options before continuation.

The scoped connector fixture refreshes the synthetic Codex app-server
catalog, runs the actual connector with `--catalog-only`, and checks that an
advertised but ungranted tier cannot be saved in the dashboard API. The
allowed model, planning mode and priority tier reach the native turn. The
SQLite and isolated PostgreSQL cases verify that a worker with a different
tier cannot claim the run and that the correct worker can.

Use the workstation launcher with `PILSNER_OFFLINE=1` and slot `wire180`.
The connector fixture is
`python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --options`.
Logs: `hub-188-provider-options-build.log`,
`hub-188-provider-options-connector.log`,
`hub-188-provider-options-sqlite.log` and
`hub-188-provider-options-postgres.log`.

This verifies provider-native Codex controls on a scoped workspace. Named
trigger agent choices, other providers' native options, and upstream daemon
plus working-directory target syntax remain separate gaps.
