# Codex browser lifecycle on a loopback model

Chromium exercised the actual Codex CLI 0.172.0 app-server through Pilsner
bcdfe7a7. The executable ran with a fresh Codex home and isolated Git repository
under the offline workstation launcher. A deterministic HTTP service on
loopback returned Responses events. It did not emulate Codex's app-server,
native thread storage, rollback, or session resume.

| Pinned case | Observed locally |
| --- | --- |
| `WEB-03D17D397833` conversation rewind | Chromium retired two turns and kept the local file change. The next request from Codex contained the retained turn and new prompt, with neither retired turn. |
| `WEB-5EA1F43A8736` archived agent | A fresh Chromium profile reopened the archive and unarchived it without a model request. The next prompt continued the same native thread with its retained history. |
| `WEB-FD09C538FBB2` worktree restore | A fresh browser restored a managed Git worktree from the archive. After reload, its restored agent displayed its history, accepted a new prompt, and continued the original native thread. |

Pilsner retains the managed checkout during archive. This fixture does not
assert the pinned legacy remove-and-recreate behavior or its MCP creation
surface. The rewind follow-up is checked after reload because two runs
completed it on the host without showing its live reply in Chromium.
The model supplied deterministic text only; this run does not qualify
hosted OpenAI responses, account authentication, subscriptions, or model
quality. It reused the local `ddb7a247` Chromium export from the relay
qualification; that renderer has the same archive and rewind UI.

To reproduce inside the offline launcher, pass the Rust executable and a
disposable copy of the vendor CLI:

```bash
node apps/workspace/scripts/smoke-real-codex-lifecycle.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CODEX"
python3 -B tests/codex_loopback_journey.py "$TEST_CODEX" "$CARGO_TARGET_DIR/debug/pilsner"
```

Workstation logs: `codex-live-222-build.log`, `codex-live-222-cli-final.log`,
and `codex-live-222-browser-qualified.log`.
