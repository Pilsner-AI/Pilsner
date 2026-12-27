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

All three worktree modes passed through the Hub, real connector, local daemon
and native-protocol provider fixture. The fixture uses a disposable Git
repository and a local bare origin. It gives the source, named branch, and
pull request different commits. The tests verify the agent's actual workspace,
commit, file contents and reply. Branch-off creates a branch named for the
execution ID, checkout-branch selects the existing branch, and checkout-pr
detaches at the local origin's `refs/pull/42/head`. The source branch and
commit remain unchanged. Synthetic forge commands are configured to reject
and record any unexpected call; the PR checkout uses the local Git ref
without invoking them.

The fixture refuses an ungranted target directory, a save without local
worktree permission, signed events with the wrong actor or repository,
and a claim after the connector withdraws worktree permission. These
attempts leave only the source checkout. Redelivery yields the same run ID,
and restoring the connector permission permits the exact job.

Logs: `hub-188-trigger-worktree-connector.log`,
`hub-188-trigger-worktree-cli.log`, and `hub-188-trigger-worktree-sqlite.log`.
The full Hub library suite passed 90 tests; the 17 external PostgreSQL tests
were skipped in that run. Integrated checkout evidence is in
`hub-188-trigger-worktree-integrated.log`,
`hub-188-trigger-checkout-branch-integrated.log`, and
`hub-188-trigger-checkout-pr-integrated.log`. The expanded fixture adds no
runtime or database change.
