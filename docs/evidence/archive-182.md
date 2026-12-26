# Workspace archive and recovery qualification

Chromium used the production web export and a Rust host on an isolated
loopback network in the `desk180` slot. The initial 47-case archive run
reported 36 passed and 11 failed. The retained checkout contract differs
from the older destructive archive fixture: ordinary archive removes the
workspace from active listings but keeps the checkout on disk. It does not
run a teardown to remove that checkout.

The revised fixtures hold an exact archive or undo request/response on the
browser socket while forwarding unrelated requests. This verified that a
second workspace can archive while the first response is delayed, and that
re-archiving a restored workspace wins over a delayed undo response. Undo
after a durable archive leaves the same untracked file intact. The shared
checkout remains after both workspace registrations are archived. Risk
confirmation tests verify that acceptance preserves dirty bytes and the
unpushed commit, while cancellation leaves the workspace active.

The scoped browser batch finished with 21 clean passes plus one pass on
retry (shortcut in another workspace while a checkout check was pending).
It covered the archive keyboard routes, archive risk confirmation and
pending indicators, shared checkout retention, the active workspace cache,
and directory archive from Command Center. The undo fixture separately
exercised keyboard undo, preservation, and a late host refusal after the
sidebar is replaced. The full archive UI suite is not qualified: the live
Archived listing and several agent restoration presentation cases still
need separate verification.

Raw logs are under `/srv/meshify/.meshify-work/build/pilsner/evidence`:
`archive-182-baseline.log`, `archive-182-recovery.log`,
`archive-182-fixtures.log`, and `archive-182-undo-final.log`.
No real worktrees, accounts, or providers were used.
