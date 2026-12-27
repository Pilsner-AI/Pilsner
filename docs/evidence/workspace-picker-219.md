# New workspace picker follow-up

Chromium used the integrated `web-217` export and a rebuilt Rust host
from this worktree at `fcbb7d57`, with disposable repositories and a
read-only GitHub tool fixture.

- The starting-ref picker showed the local branch two commits ahead
  of origin. Selecting it created a worktree containing the local
  commit. The host computes ahead and behind from existing commits,
  with one shared 500 ms budget after ranking the requested rows; it
  does not fetch to produce a label. The bridge also verified a branch
  that was one commit behind.
- The Existing worktree choice appeared for a manually linked checkout
  after explicit registration. The host list omitted the same path
  before registration. Selecting it launched the mock agent in that
  exact checkout. Repository access rules were unchanged.
- Both default-base scenarios verified the exact base and remote
  through Pilsner checkout status and confirmed Git ancestry. The
  Pilsner cases no longer read Paseo's private worktree metadata.
- Pasting the fixture GitHub PR selected it as the starting ref and
  added a clickable attachment with the verified title and number.
  Clicking opened the expected URL, intercepted locally by Chromium.
  Branch search still worked; selecting main created a worktree
  without content from the PR. The numbered lookup uses the already
  authorized repository, uses GET only, and ignores foreign results.

The read-only fixture did not fetch a real PR head or exercise write
permissions or a live forge. The ordinary GitHub text search tests and
three forge bridge cases passed. Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/workspace-picker-219`:
`browser-final.log` (three branch cases), `existing.log`,
`pr-fresh.log`, `bridge-fixed.log`, and `forge-tests.log`.
