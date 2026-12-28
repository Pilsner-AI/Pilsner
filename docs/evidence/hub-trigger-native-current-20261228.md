# Hub native trigger qualification

The current Rust host and Hub connector passed the native provider trigger
journey from commit `1cc803833d2f7b16e66b3d05383fbf4d2f711f1e`.

Command:

```text
PILSNER_OFFLINE=1 scripts/meshify-run hubnative-evidence \\
  python3 -B tests/hub_trigger_native_journey.py \\
  /srv/meshify/.meshify-work/build/pilsner/cargo/hubnative-current/debug/pilsner
```

Result: **codex, claude, opencode, pi, omp and pi-reject passed**. The run
also exercised native approval settings, conversation reuse, busy steering and
rejected steering. The connector's cold-start request budget is 30 seconds so
the first Hub observation remains bounded without racing provider startup.

Raw log: `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-trigger-native-current-20261228.log`

SHA-256: `3b6fca7c6573858054439d15145bc903662720630bb98316e3bacf171fbefe5a`
