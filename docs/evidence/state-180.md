# Residual state and persistence qualification

The reference was the data model and implementation at Paseo 0.21.3
(`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`). The push client journey
also built its codecs and clients from 0.20.1
(`ccec0727196aa4790a681349656ac01bdd51100e`). Runs used offline slot
`wire180`, temporary homes, and synthetic providers. No test connected
to Expo, a third-party MCP endpoint, or a provider account.

| Surface | Direct observation |
| --- | --- |
| Web attachment store and attachment metadata | A fresh store connection reads the exact committed binary bytes and recovers its ID, MIME type, storage key, filename, byte count and creation time. A Blob preview returns the same bytes, and deletion persists. Forcing a real IndexedDB abort after the put request succeeds rejects the save and leaves no row. |
| Draft store | The focused recovery suite preserves surviving legacy siblings, selects a readable recovery checkpoint after interruption, rejects stale cross-window updates, and keeps cleared or sent text from reappearing. The browser draft journey additionally qualifies restoring unsent input in the app. |
| Replica row store | Real Chromium connections verify that one tab cannot apply directory deltas after another evicts its baseline. The cache suite verifies exact row reads, an atomic repair of an invalid row and its checkpoint, and storing a directory batch and checkpoint together. The native SQLite adapter is exercised with its test double. |
| Directory-backed vs. workspace-owned keying | Checkout status and pull request cache tests use host and directory keys, preserve other directories on push updates, and cover path normalization. Workspace attachments and working diff comparison tests keep separate workspace IDs independent when they share a directory, and use the directory only as a fallback. |
| Store surface rules and app stores | Attachment callers receive a committed receipt; the browser replica cache owns rejected writes and checkpoint repair; the draft store owns read-merge-write ordering and its finalization checkpoint. The callers do not coordinate raw writes. The web app suite and offline draft browser journey exercise these persistence boundaries. |
| Agent feature union | The wire journey with both pins observes the boolean plan toggle and the service tier select. The app's provider-options contract also verifies selected values after restart, rejection of unsupported values, and the settings sent to Codex. |
| Serializable agent config | The options and MCP creation journeys create agents with titles, provider and model settings, thinking options and private system instructions, then observe the same settings on native resume. A synthetic provider in the catalog journey receives the same persisted explicit MCP server setup after restart. Pilsner keeps instruction and MCP data out of public snapshots; the pinned projection does not serialize arbitrary provider `extra` fields. |
| Provider tool catalog policy | The local operator's exact `providers` entry accepts `paseoTools.enabled` and `paseoTools.disabledTools`. The synthetic Codex app-server launches the actual scoped `pilsner-mcp`: a single hidden tool is absent and refused, a custom provider sharing the adapter retains it, and a third provider disables its whole bundled catalog after restart. Explicit MCP configuration remains in place. Voice is independently scoped; this does not enable a browser group or arbitrary plugins. |
| Schedule run history | A real schedule creates a synthetic worktree and launches the configured provider. The run has a stable ID, timezone-aware ordered timestamps, a run-scoped agent, and a terminal success state. The same run is returned from inspect, logs and an idempotent replay after daemon restart. |
| Push token store | The pinned mobile clients register, reconnect and renew with preserved preferences, cannot revoke another client's token, and remove the registration explicitly. SQLite confirms the sealed registration and final deletion. Pilsner uses its existing SQLite store rather than writing a plaintext `push-tokens.json`. No delivery provider was configured. |

The IndexedDB attachment store now waits for its transaction to complete
before returning a save, delete, or cleanup result. An abort can follow a
successful individual request. This keeps persisted drafts from receiving
attachment metadata for an uncommitted Blob.

The focused Vitest run passed 20 files and 197 tests, including Chromium. A
separate draft recovery run with the cached engine asset passed all nine
tests, including the WASM variant skipped on the first run. The
Rust CLI, worker, and MCP server built with the locked dependencies. The
provider tool restrictions, existing global tool group settings, provider
options, private instructions, durable schedule run, and both pinned push
journeys passed. This run does not qualify native-device IndexedDB
alternatives or push delivery.

Reproduction commands, run via the absolute Meshify launcher in slot
`wire180` with `PILSNER_OFFLINE=1`. The raw outputs use the prefix
`state-180-` in the SSD evidence directory:

```bash
base=/srv/meshify/.meshify-work/build/pilsner
deps=/srv/meshify/.meshify-work/projects/pilsner/apps/workspace
old="$base/upstream/paseo-0.20.1"
current="$base/upstream/paseo"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
cargo fmt --all --check
cargo build --locked -j 6 -p pilsner-cli -p pilsner-terminal-worker -p pilsner-mcp
bin="$CARGO_TARGET_DIR/debug/pilsner"
python3 -B tests/provider_tool_catalog_state_journey.py "$bin"
python3 -B tests/onboard_tools_journey.py "$bin"
python3 -B tests/schedule_wire_journey.py "$bin"
python3 -B tests/mobile_push_pinned_journey.py "$bin" "$(command -v node)" "$deps" "$old" "$current"
PILSNER_WORKSPACE_SCRIPTS="$deps/scripts" node apps/workspace/scripts/contract-provider-options.mjs "$bin"
python3 -B tests/mcp_create_journey.py "$base/cargo/releasea608/release/pilsner"
```

For the app tests, use the installed workspace and app dependencies on the
SSD and run from `apps/workspace/packages/app`, with
`PLAYWRIGHT_BROWSERS_PATH=$base/playwright-browsers`:

```bash
node "$deps/node_modules/vitest/vitest.mjs" run --maxWorkers=2 \
  src/stores/draft-store src/stores/draft-keys.test.ts src/runtime/replica-cache \
  src/attachments/web/indexeddb-attachment-store src/attachments/store.test.ts \
  src/attachments/workspace-attachments-store.test.ts \
  src/git/working-diff-comparison/state.test.ts src/git/checkout-status-cache.test.ts \
  src/data/push-router.test.ts
PILSNER_TEST_WORKSPACE_WASM="$deps/packages/app/public/pilsner-engine.wasm" \
  node "$deps/node_modules/vitest/vitest.mjs" run --project unit src/stores/draft-store/recovery.test.ts
```
