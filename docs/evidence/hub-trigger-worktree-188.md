# Scoped Hub trigger worktrees

An exact daemon and directory target can request a managed worktree when
its connector opts in with `--report-target-paths --allow-trigger-worktrees`.
Hub checks the fresh grant when saving and claiming the trigger. Worktree
runs require a new agent; they do not reuse a checkout through continuation.
`branch-off` supports the execution ID token in its new branch name.
`checkout-branch` and `checkout-pr` use the existing daemon worktree modes.

The connector creates the worktree under its selected parent workspace with
the run's durable operation key. Before launch it checks the returned parent,
project, managed workspace ID, and exact local checkout path. It does not
grant the Hub permission to supply the derived workspace ID.

The scoped connector fixture refused a worktree without local permission,
then created a branch named for the actual run ID in a disposable Git
repository. The agent used the derived workspace and delivered a reply.
The source checkout stayed on its original branch. The separate CLI fixture
passed branch-off, checkout of an existing branch and a synthetic pull request,
plus restart receipts and retained changes. Only branch-off was exercised
through the Hub connector; no real forge account was used.

Logs: `hub-188-trigger-worktree-connector.log`,
`hub-188-trigger-worktree-cli.log`, and `hub-188-trigger-worktree-sqlite.log`.
The full Hub library suite passed 90 tests; the 17 external PostgreSQL tests
were skipped in this run. This slice adds no schema change.
