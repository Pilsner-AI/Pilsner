# Permission resolution and activity logs

Tests used the Rust daemon with temporary homes and synthetic providers, and
the clean Paseo 0.20.1 (`ccec0727196aa4790a681349656ac01bdd51100e`) and
0.21.3 (`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`) protocol codecs.

| Row | Observation |
| --- | --- |
| `WIRE-A9009A1E0261` | Both codecs decode the nested `agent_stream.event.type = permission_resolved` from a real synthetic Claude plan approval. The legacy timeline and the owned timeline receive the same request and resolution; only the owned frame has a subscription ID. The legacy top-level event still arrives, and a socket with no subscription receives neither event. |
| `WIRE-8A8EEFA1D9D2` | Both codecs accept an uncorrelated `cancel_agent_request` for an unknown agent and decode the daemon's `activity_log` error, including its timestamp. The diagnostic omits the supplied agent ID. This does not qualify voice logs or any other activity log variant. |

Both pinned session unions reject the detached `send_agent_message` and
`agent_list` declarations. They remain open, as do `artifact`, `agent_status`,
`assistant_chunk`, plugin notification targets (`agent`, `workspace`, `screen`),
and provider action-result notices (`info`, `warning`). The audit found no
server producer for the first three stream shapes in the pinned upstream tree.

Under the absolute `/srv/meshify/.meshify-work/projects/pilsner/scripts/meshify-run`
launcher, slot `wire180`, set `PILSNER_OFFLINE=1`. Use `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, and `CARGO_INCREMENTAL=0` for Cargo.

```bash
base=/srv/meshify/.meshify-work/build/pilsner
deps=/srv/meshify/.meshify-work/projects/pilsner/apps/workspace
old="$base/upstream/paseo-0.20.1"
current="$base/upstream/paseo"
capture="$base/evidence/wire-182/permissions.json"
cargo build --locked -j 6 -p pilsner-cli -p pilsner-terminal-worker
python3 -B tests/claude_permissions_journey.py "$CARGO_TARGET_DIR/debug/pilsner" "$capture"
node tests/wire_permission_resolution_codec.mjs "$deps" "$old" "$current" "$capture"
python3 -B tests/agent_resume_journey.py "$CARGO_TARGET_DIR/debug/pilsner" --sdk "$deps" "$old" "$current"
cargo fmt --all --check
```
