# Real GitHub fixture limitation

The installed App can create organization repositories and an all-repository
installation token can push and clone the temporary fixture. The default local
GitHub helper intentionally issues a repository-scoped token, so the all-scope
token is supplied only for this qualification run.

The fixture was hardened to honor `TMPDIR` on the Meshify volume and to use the
organization REST endpoint when `PILSNER_GITHUB_OWNER` is set. With the
all-scope token, GitHub creation, branch push and PR creation pass, but the
Rust legacy worktree route returns `The worktree request or registered checkout
is unavailable` because the upstream real fixture does not register and trust
the cloned checkout first. No qualification is claimed until that product
contract is resolved. The latest run is under
`/srv/meshify-work/build/pilsner/evidence/auto-archive-real-current-08.log`.
