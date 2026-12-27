# New workspace form and route states in Chromium

The guarded Playwright runs used the integrated production export
`evidence/web-217/web` and Rust host `cargo/usage-217/pilsner`, with
disposable hosts and projects and no vendor accounts. Tests were read from
the worktree at `b7c2e146` plus the changes in this commit.

| Rows | Observed interaction |
| --- | --- |
| `UI-522D91A2CAC0` | Switching chat and terminal launch modes keeps their drafts separate, suppresses chat-only controls in terminal mode, and remembers the selected mode. Removing a profile falls back to chat. |
| `UI-65B8EE699B7E`, `UI-7D6B65273C37`, `UI-98CEE27A2A1E`, `UI-FBFF42F57E6D` | The 11 entry cases passed: keyboard and command-center entry, project focus return and preselection, isolation visibility by repository type, and preservation when the remembered workspace was archived elsewhere. The form selected the starting branch and created a worktree from it. Three creation cases passed after the fixture canceled its own running mock agents before workspace cleanup. |
| `UI-D0FE15E71000` | The starting-ref toolbar held its height on cold open and clamped to a short viewport. The branch picker accepted a filtered choice with Enter and closed without changing the ref on Escape. |
| `UI-A0BFD0BC5877` | Cold compact agent links hydrated without opening the sidebar; an already rendered workspace survived host reconnect; a cold offline workspace gated its interior while leaving Settings reachable. Recoverable, missing, and retryable restore states also passed. |
| `UI-217109C78FA4` | Clicking Restore displayed Unarchiving, recreated the worktree, restored its existing agent tab and removed the gate. A second client received the restored workspace and the Changes pane remained interactive. This proves the visible handoff, not each internal hold in isolation. |
| `UI-4076D211D9BE` | A fresh browser recorded the splash mounting before Welcome and disappearing once Welcome was visible. The separate saved-host mobile viewport case showed the saved host shell without desktop-only startup messages. |

The broad exploratory run recorded 33 passes, 11 failures, and two skips.
Three failures were fixed fixture cleanup and passed on rerun. Two
Metro-only module-budget tests did not start because the guarded
development fixture could not resolve Expo Camera. Two cases still read
upstream's private `paseo/worktree.json` after their Git ancestry checks
passed. The Rust fixture did not show the local branch's ahead annotation
or the existing-worktree isolation option in those scenarios. Two pasted
GitHub PR cases did not show the expected PR context; live-account PR
coverage was skipped. These gaps are open; the targeted branch and form
checks do not qualify those cases. The focused reveal-hold unit attempt
could not resolve app dependencies in the isolated worktree.

Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-forms-218`:
`focused.log`, `cleanup.log`, `route-states.log`, and `splash.log`.
