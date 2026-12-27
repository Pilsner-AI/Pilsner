# Hub trigger launch choices

The connector reads the local daemon's provider catalog for its granted
workspaces and publishes only usable provider, model, mode, and thinking IDs.
Hub requires a report from the same organization and current worker grant.
Reports expire after a minute; starting Hub again requires a fresh report.
Revocation or a changed grant stops Hub from using an older report.

The authenticated launch choices endpoint reports when a workspace has a
connected worker. Public trigger validation and install require a reported
choice and identify the unavailable setting. A dashboard save checks new or
changed targets and agent settings against the same choices. A prompt-only
edit can succeed when the worker is offline, without rewriting saved settings.

The Hub integration tests cover missing reports, invalid model/mode/thinking
one field at a time, revoked workers, and an offline dashboard edit. The
full provider fixture publishes choices from a real enrolled connector before
saving the trigger. The existing public install fixtures republish choices
after reopening Hub and exercise install retries and project dispatch.

The dashboard editor displays provider, model, mode and thinking choices for
the workspace in the current draft. It labels unavailable authored values and
keeps them until the operator explicitly applies a selected combination. An
apply changes only the agent block and leaves unrecognized layouts editable in
YAML. The isolated Chromium fixture switches workspace online and offline,
saves a selected combination, checks comments outside the block and fits a
390-pixel viewport.

```bash
cargo test --locked -j 6 -p pilsner-hub --test hub --test public_triggers --test project_install
python3 -B tests/hub_trigger_outputs_journey.py "$CARGO_TARGET_DIR/debug/pilsner"
```

Use the absolute workstation launcher, `wire180` slot, `PILSNER_OFFLINE=1`,
and the same Cargo profile flags as the continuation evidence. The browser
fixture is `crates/hub/tests/trigger-agent-browser.mjs`. This does not qualify
provider-native option support or catalog discovery across multiple Hub
replicas. See `hub-trigger-steering-20261227.md` for active turn evidence.
