# Local Git commits

The pinned app's Commit action sends `checkout_commit_request` with
`addAll: true` and no message. The Rust bridge returns the correlated
`checkout_commit_response`. It stages all non-ignored changes in the registered
checkout, including deletions and untracked files, and derives a local subject
from the staged filenames. Callers can pass a message and `addAll: false` to
commit the current index while preserving unstaged edits. Existing diff
subscriptions observe the new commit on their next refresh.

The checkout must be registered and writable for the session. Commits are
refused when any part of the checkout or its Git metadata is protected. Git
uses the configured author and committer identity. The bridge does not invoke a
provider for subjects and disables Git hooks, signing, and fsmonitor. It
refuses repositories with configured external clean or process filters.
Commit All uses Git's usual add-then-commit sequence: if the commit fails after
the add succeeds, changes remain staged for inspection or retry.

The pinned app has no file or hunk staging controls or corresponding session
messages. Existing Pilsner `git.stage` and `git.unstage` workspace commands
operate on literal paths. Unstaging only changes the index, including before
the first commit. Hunk staging and remote Git actions are outside this workflow.

The branch picker searches local branches and cached `origin` branches. Exact
search also lists fully qualified branches from other cached remotes. Validation
checks those refs without talking to a remote. Switching to a cached ref creates
a local branch at that commit without fetching. Git refuses to switch if the
target is already active in another worktree or switching would overwrite
tracked, untracked, or ignored files. The worktree list shows only live
checkouts that are independently granted to the session.

Use the branch picker's rename action to move the current local branch.
It preserves the index, worktree edits, untracked files and commit ID.
It refuses an existing destination, a detached or unborn HEAD, or a
checkout with a Git operation in progress. The host records the request
before calling Git. Retry a lost response with the same request ID. If
the operation was interrupted, inspect the current branch and status
before issuing a new request.

In a managed worktree, change the comparison base without switching
branches. Use an exact ref to distinguish local and remote branches with
the same name. Bare names prefer the tracked or cached remote branch.
A tag or unambiguous commit ID is also accepted. The host stores the
resolved value on the active workspace records, independently of the
original creation journal. This changes history classification without
changing HEAD or contacting a remote.
