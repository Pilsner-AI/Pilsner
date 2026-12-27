# Workspace setup on the Rust host

The existing trusted worktree setup runner reports bounded command output,
status, and exit code. The host sends running snapshots to the existing
setup subscriptions and keeps the final details in the checkout journal for
later observation. Trust for both the source and the worktree is still
required for explicit setup. Malformed configuration reports the selected
file without publishing parser internals.

The production Chromium export passed both complete files on the isolated
Rust host, with no skips or retries:

| Browser file | Cases | Parity row |
| --- | ---: | --- |
| `workspace-setup-streaming.spec.ts` | 9 | `WEB-1BA968D2D8D8` |
| `workspace-setup-runtime.spec.ts` | 1 | `WEB-C31FAEF8F54F` |

Coverage includes live output, command failure, empty setup, releasing and
reopening the setup subscription, and starting a terminal in its new
worktree. The Rust authority test refused untrusted and denied runs before
they copied or executed anything, and verified both stdout and stderr after
authorized setup completed.

See `setup-streaming-browser.json` and `setup-streaming-policy.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
The separate fork setup gate and archive undo rows remain open.
