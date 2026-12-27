# Workspace archive recovery at b099eeeb

Opening the optimistic workspace while Undo was held used to start a
terminal subscription. The host still considered the workspace archived,
so the subscription failure forced a reconnect and canceled Undo. The
workspace now defers those subscriptions and preserves its tab layout.
Undo waits for the restored agent snapshots before normal reconciliation
resumes, so the current tab and its order survive the handoff.

Cold restore keeps the recovery screen visible while the client loads the
restored agent directory and visible chat history. The workspace opens with
its tabs and chat ready, without the transient agent loading screen.

Chromium passed all 14 Workspace Archive Undo cases and all four archive
tab cases with one worker and no retries. CLI and UI archive still close
newly archived agent tabs across pages. The production export, app
typecheck, and 18 archive and recovery unit tests also passed.

Reports are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`archive-recovery-v3-full.json`, `archive-recovery-v3-typecheck.log`,
and `archive-recovery-v3-unit.log`.
