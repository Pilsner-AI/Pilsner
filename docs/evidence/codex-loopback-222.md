# Codex browser lifecycle on a loopback model

Chromium exercised the actual Codex CLI 0.172.0 app-server through Pilsner
ff7814fa. The executable ran with a fresh Codex home and isolated Git repository
under the offline workstation launcher. A deterministic HTTP service on
loopback returned Responses events. It did not emulate Codex's app-server,
native thread storage, rollback, or session resume.

| Pinned case | Observed locally |
| --- | --- |
| `WEB-03D17D397833` conversation rewind | Codex's native shell tool changed a tracked file. Chromium retired two turns and verified the file still held the bytes written by Codex. The next request contained the retained turn and new prompt, with neither retired turn. |
| `WEB-5EA1F43A8736` archived agent | A fresh Chromium profile reopened the archive and unarchived it without a model request. The next prompt continued the same native thread with its retained history. |
| `WEB-FD09C538FBB2` worktree restore | A fresh browser restored a managed Git worktree from the archive. After reload, its restored agent displayed its history, accepted a new prompt, and continued the original native thread. |

Pilsner retains the managed checkout during archive. This fixture does not
assert the pinned legacy remove-and-recreate behavior or its MCP creation
surface. The fresh browser opens the host's Archived panel directly and
selects the exact worktree. Waiting for the unrelated live source workspace
row could time out before the test reached the archive.

The live rewind failure reproduced on the previous renderer. After a rewind
through event 54, Chromium still held cursor 49. Forward pages correctly began
at rewind marker 55, but the reducer treated the retired events as missing
and repeatedly requested them. The reducer now accepts a forward page that
starts at a rewind marker covering the entire gap. The browser regression
requires exactly one visible follow-up reply on the same document and socket.

The cold unarchive timeout was reproduced by delaying a real archived-agent
read until after the host committed unarchive. The older response closed the
restored tab. Archive repair now discards reads superseded by a directory
update or archive-head removal. The browser checks the pinned cold agent link,
an empty transcript before its first history response, no load or sync
errors, and same-thread continuation with no extra model request during
unarchive. The fixture holds the first archived history response for the
empty-state check: Pilsner can otherwise show saved history read-only before
unarchive, unlike the pinned cold case.

The loopback model supplied deterministic text and one fixed shell tool call.
The browser fixture delegates shell isolation to the offline launcher and
targets only its temporary checkout. This run does not qualify hosted OpenAI
responses, account authentication, subscriptions, or model quality.

To reproduce inside the offline launcher, pass the Rust executable and a
disposable copy of the vendor CLI:

```bash
node apps/workspace/scripts/smoke-real-codex-lifecycle.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CODEX"
python3 -B tests/codex_loopback_journey.py "$TEST_CODEX" "$CARGO_TARGET_DIR/debug/pilsner"
```

Workstation logs: `codex-live-222-build.log`, `codex-live-222-cli-final.log`,
and `codex-live-222-browser-qualified.log`. The live rewind reproduction is
`codex-live-222-wire-1.log`; the fixed export, reducer tests and browser
checks use the `codex-live-222-rewind-` prefix.
The delayed archive reproduction and qualification use the
`codex-live-222-unarchive-` prefix.
The native file write and worktree restoration checks are in
`codex-worktree-223-browser.log`. The host and renderer builds are in
`codex-worktree-223-build.log` and `codex-worktree-223-web.log`.
