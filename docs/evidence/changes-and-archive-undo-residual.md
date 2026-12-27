# Changes and archive undo residuals

The production Chromium sweep in `changes-worktree-initial.json` passed 53 of
69 Changes cases and 7 of 14 archive undo cases before the focused fixture
updates. The Changes fixture now registers repositories before creating
managed worktrees. Four focused base-picker cases passed, including preserving
the selected ref through a reload and retrying a missing branch. The default
branch's local pin label still fails. The archive failure toast after sidebar
replacement passed with the Rust host's shorter workspace-not-found message.

Remaining Changes failures include the absolute workspace scope for nested
repository paths, loopback fixtures that expect local Git remotes to activate
production push and pull, a live comparison refresh, and large-diff behavior.
Remaining undo cases include assumptions that normal archive moves or removes
the checkout and runs teardown, as well as rendering and timing failures.
Neither parity row is verified.

See `changes-worktree-initial.json`, `changes-worktree-prereq-final.json`, and
`archive-undo-error-final.json` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-184`.
