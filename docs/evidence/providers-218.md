# Provider browser qualification on b7c2e146

The browser ran offline using evidence/web-218/web and isolated Rust hosts.
Modeless and switching used the copied usage-217 host; the catalog used
the branch build with the new pinned recipes.

| Row | Result | Evidence |
| --- | --- | --- |
| WEB-9789784BDA80 | 2/2: stale Pi mode is cleared and Codex priority survives applying a profile and immediate submission | modeless.log, 07d43679 |
| WEB-B63BF4F7E3FB | 4/4: desktop staging and rewind across reload, queued handoff, editing and interrupting the active turn, and compact layout | first two passes in switching-final.log, final two in switching-tail.log, 03f92b9c |
| WEB-E9BFEC86E0D4 | 6 current-host passes: Junie, fx, light and dark Hoplite registration/removal, pre-opt-in exclusion, and Goose | catalog.log, df5d8452 |

Two legacy JavaScript host scenarios remain unverified: the Hoplite update
prompt and Goose ACP fallback. The old daemon fixture and its dependencies
are unavailable in this checkout. Registration does not prove execution
or vendor account interoperability. The Rust catalog checks passed 4/4
(acp-unit.log), the recipe generator check passed, and app type checking
passed with the final change (types-verified.log).

Logs and captures: `/srv/meshify/.meshify-work/build/pilsner/evidence/providers-218-worker/`.
