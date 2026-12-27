# Real GitHub auto-archive qualification

The current Rust host completed the real GitHub merge/archive/restore journey
from commit `4f8c8ecb`. The fixture created a temporary public GitHub
repository through the installed Pilsner App, created and merged a real pull
request, cloned the default branch on the Meshify volume, registered and
trusted the checkout, created the change-request worktree, enabled automatic
archive, refreshed the forge state, verified archive relocation, restored the
workspace, and verified the merge latch kept it active.

Result: **1 passed, 0 failed**.

The run used a short-lived all-repository installation token only for the
temporary fixture, with all checkout and test paths under
`/srv/meshify-work`. Raw output is retained at
`/srv/meshify-work/build/pilsner/evidence/auto-archive-real-clean.log`.

The Rust forge client now accepts GitHub App installation tokens by probing the
scoped repository API when `gh auth status` has no user identity. The real
fixture also keeps temporary Git paths on Meshify and isolates its Git config.
