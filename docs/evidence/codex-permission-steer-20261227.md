# Codex permission steer, 2026-12-27

The Codex browser fixture exited immediately after returning its
`collaborationMode/list` response. Commit `dcfa9c1c` keeps that bridge alive
so it can forward subsequent requests to the native app-server. This changes
only the test fixture.

An offline RPC comparison used the disposable Codex CLI 0.172.0 and a fresh
provider home for each wrapper. Both wrappers returned results for
`initialize` and `collaborationMode/list`. The original wrapper closed its
output without a result for `thread/list`; the fixed wrapper forwarded the
request and returned the real app-server response.

The wrapper supplies the Plan and Default capability listing for this CLI.
It does not synthesize plan events or handle turn execution. The Chromium
scenario uses a deterministic Responses endpoint on loopback. No account
credentials, developer transcripts or hosted inference were used.

The full Codex case passed in Chromium (1 passed, 0 failed; 12.0 seconds
for the case). The browser used the SSD static export and release candidate
host. It collapsed and reopened the pending plan, then sent the follow-up
through the composer. The native Codex turn returned `CODEX_STEER_RECEIVED`.
The browser kept the rejected plan above the follow-up and reply before and
after reload. It could reopen the rejected text; the host refused a stale
decision and kept the plan text out of generic logs.

Raw evidence is under
`/srv/meshify-work/build/pilsner/evidence/codex-permission-steer-20261227/`.
See `wrapper-rpc.log` for the RPC comparison, and `complete.log` and
`complete-artifacts/` for the passing browser run. Both initial Chromium
runs using the debug host timed out before browser assertions
(`baseline.log` and `fixed.log`). The first release host run reached the
assertions after reload but exceeded the 90-second cap during teardown
(`release.log`). The passing run used the pinned upstream's 420-second
cap and unchanged assertions.

This qualifies the Codex case of `WEB-B5D48DC9BC9F`. The separate Claude
case in the same upstream spec was outside this run, so the shared parity
row remains inventoried.
