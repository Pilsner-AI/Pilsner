# Retained worktree recovery

The recovery view recognizes a managed checkout that local owner retirement
moved into its retained directory. It verifies the existing retirement receipt
and Git checkout identity before offering Restore. It reads the retained
checkout's actual branch, including a detached HEAD. Ordinary archive still
keeps the checkout in its original directory.

The production Chromium export and isolated Rust host passed both full files,
with no skips or retries:

| Browser file | Cases | Parity row |
| --- | ---: | --- |
| `worktree-restore.spec.ts` | 8 | `WEB-9727BED2E305` |
| `worktree-restore-after-restart.spec.ts` | 1 | `WEB-A3D3017C9FDE` |

The browser covered committed content, restoring archived agents, the detached
HEAD, retry when the source repository returns, and a missing workspace with
no retained checkout. The restart case checked the branch and committed
content after reopening the same host home. The CLI force archive journey
passed, including preservation of staged, edited, and untracked content,
collision refusal, and restore after restart. Strict daemon Clippy passed.

See `worktree-recovery-browser-qualified.json`,
`recovery-live-branch-wire-final.log`, and `recovery-live-branch-clippy.log`
under `/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
