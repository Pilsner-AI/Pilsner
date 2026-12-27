# Workspace waiting, model choices, and restart

Chromium used a production export, the rebuilt Rust CLI, isolated host homes,
temporary Git fixtures, and the deterministic Mock provider.

- `workspace-waiting-status.spec.ts` (WEB-2CEA30E036AE): eight cases passed
  across the runs. The five formerly skipped shell cases exercise the real
  host's timed Mock background job events. The waiting row retains its height,
  switches to unread when the job finishes, moves to Ready to review, honors
  the count preference, and shows waiting in the child pill. The same-workspace
  completion tests also passed. A combined run hit an isolated CLI timeout in
  the extra lead test; a focused run passed.
- `workspace-model-regressions.spec.ts` (WEB-56703C3B4AF2): all six
  distinct cases passed across the runs. The fresh directory creation path
  now uses a local preview for an untitled workspace with preferred metadata
  providers configured. The title comes from the first nonblank prompt line
  and is limited to 60 UTF-8 bytes at a word boundary. There is no additional
  provider invocation, and a manual rename survives a reload. The
  cross-workspace UI case projects the exact test child's relationship in
  its directory and timeline replies; it does not exercise host authorization
  for cross-workspace creation.
- `workspace-model-restart.spec.ts` (WEB-F2C871002A17): the live Chromium
  session saw a running badge before the Rust daemon restarted and a fresh
  `generation_changed` directory snapshot with recovered attention status
  afterward. Early runs could keep Working because the old test helper
  killed the independent terminal worker and left its record behind. The
  resulting terminal subscription failure closed each replacement socket.
  After preserving the worker during host restart, both final runs cleared
  the badge without a reload. The agent stayed in its original workspace
  and the new sibling inherited no agent. The legacy JSON migration case
  was skipped for the Rust project and is not qualified here.

Artifacts are under `/srv/meshify/.meshify-work/build/pilsner/evidence/web-209`.
`baseline-built.json` records the preliminary waiting pass and failing title
and cross-workspace cases. `qualified.json` records the fresh-build pass for
the five background-shell checks and the generated title. `model-fixed.json`
records five model passes after the fixture corrections; its one failed
test timed out in worker startup before any browser assertions.
`final-targets.json` contains the focused ownership and waiting lead passes.
`restart-subscription-diag.log` records the terminal connection failure.
`restart-preserved-worker.json` records both final live restart passes.
`title-tests.log` records the Rust title
test for bounded input and explicit title preservation.
