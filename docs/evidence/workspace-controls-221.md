# Schedule, dictation, and script controls

The guarded Chromium run in `controls-schedules-218.log` passed all eight
schedule cases: model hydration after reopening and across hosts, empty
and connecting states, dismissal, project selection, host changes,
worktree isolation, archive cleanup, and age updates while idle. All four
new-workspace dictation cases passed, covering pending and failed prompts,
recording controls after fullscreen, retry after restoring access, and
the terminal prompt failure path. This used local media fixtures.

The same run exposed two profile problems and a setup problem. The
[profile rerun](providers-218.md) and [owner review](reviewed-setup-219.md)
record the fixes and passing cases separately.

`scripts-ui-220.log` contains 23 passing unit cases and four passing
Chromium component cases. These cover service health and completed icons,
host port copying, compact and desktop script actions, tunnel state and
failures, scoped provider lists, menu placement, stop/restart ordering
and the visible/hidden and unmounted restore holds. The browser fixture
uses controlled tunnel responses; it does not test an external tunnel.

Artifacts: `/srv/meshify/.meshify-work/build/pilsner/evidence/`.
