# Rust-backed compose and workspace qualification

On 2026-12-26, Chromium ran against an isolated daemon built from
`e15f1f56`, its terminal worker, and the `web-162-local-host` export.
Queue, permission, consecutive-turn, and desktop automation cases were
outside this run. No real providers or external services were used.

The composer, autocomplete, control density, Escape, whitespace, and
changed-file attachment pack passed 49 cases on the initial run. The
creation lock case passed after resolving the local protocol build. The
branch-picker case passed when it explicitly selected the fixture project
and searched for its real branch. The existing review attachment fixme was
skipped. The draft and tabs pack passed 17 cases, including terminal
profiles, relative navigation, tab rename, draft close, and model history.

The workspace pack verified same-directory workspaces, two lifecycle paths,
multiplicity, pane remounting, and relative navigation. The main checkout
lifecycle test originally passed its assertions but leaked its fixture
project. The fixture now finishes only its own mock agents and closes only
its own terminals before removing the recorded projects. The rerun passed
13 of 14 cases before the title fallback change; the remaining title case
showed the Rust daemon included multiple prompt lines in its provisional
agent title, unlike the UI. The daemon now derives that fallback from the
first nonempty prompt line and leaves explicit names untouched.
Both title handoff cases passed on the rebuilt daemon with a fresh host
per case (9.2 seconds), including a subsequent explicit rename.

The archived-agent paging case passed with 50 generated entries after the
fixture seeded them serially under the daemon's creation limit. This does
not verify the separate sub-agent archive behavior or every archive undo
case. Published-version creation tests require an external package
fixture; plugin installation, restore, and setup-streaming failures from
the wider diagnostic runs are not counted as verified here.

The wider runs passed 17 of 19 navigation and UI cases, 10 of 16 workspace
surface cases, and 13 of 22 archive and recovery cases before the paging
fixture fix. The script-menu resize, unrelated-workspace render isolation,
and waiting-status cases did not qualify. The worktree and creation
diagnostic pack reported 12 passed, 30 failed and six not run; it included
the external published-version tests and directory plugin assumptions.
Rust formatting and strict all-target daemon Clippy passed.
