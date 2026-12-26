# Browser terminal scenarios against the Rust host

The baseline used Rust revision `759d1832` and static web export
`web-155-e38d4113`. It ran 43 tests in 13 ordinary Chromium files with
synthetic local fixtures. The baseline was 25 passed, 17 failed, one
skipped. The production change sends terminal query replies from the PTY
host, advertises palette and resize ownership to the browser, and restores
the requested history on chunked streams. The legacy unchunked cap remains
500 lines. No browser assertions were weakened.

All 43 cases passed across the final runs. The integrated run passed 35.
The two cursor cases passed with WebGL2, and the six remaining cases
passed in a focused rerun: five profile cases after translating their
legacy fixture configuration, and a tab rename case whose hover assertion
timed out in the integrated run.

The updated protocol query file passed all nine cases with complete PNG
fixtures. It covered OSC, DSR and DEC color behavior, image paste ownership,
remote uploads, local drops, gesture order, cancellation and reconnect.
The resize, Find, restored title and styled Unicode history cases also
passed against the revised Rust code. The focused terminal, terminal worker
and bridge Rust tests passed (30 tests), as did strict Clippy on those crates
and the daemon.

Default headless Chromium could not create a WebGL2 context, including
with SwiftShader requested. Both visual cursor tests passed on the real
WebGL renderer in full Chromium with `--ignore-gpu-blocklist`,
`--use-gl=angle` and `--use-angle=gl`. The first run omitted the Vim Find
case per its existing skip. The alternate-screen file also launches
`vim` without an availability guard;
its initial result alone does not establish a Vim session. The integrated
rerun used a local `vim` alias for the installed Debian Vim 9.1 tiny binary.

Logs, traces and screenshots are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/browser-155-terminal`:
`run.log`, `final.log`, `png.log`, `tests-final.log`, `clippy-final.log`,
`webgl.log`, `webgl-support.log`, `webgl-full-support.log`,
`angle-cursor.log`, `integrated.log` and `terminal-retry.log`.

No soak suites, production provider accounts or external services were used.

The 13 exercised files were:

- `direct-terminal-shortcut-pane-placement.spec.ts`
- `new-workspace-launch-terminal.spec.ts`
- `terminal-activity-indicators.spec.ts`
- `terminal-alternate-screen.spec.ts`
- `terminal-find.spec.ts`
- `terminal-font-family.spec.ts`
- `terminal-profile-icons.spec.ts`
- `terminal-protocol-query.spec.ts`
- `terminal-retained-tab-stream.spec.ts`
- `terminal-split-resize.spec.ts`
- `terminal-stuck-size.spec.ts`
- `terminal-tab-title-loading.spec.ts`
- `workspace-terminal-tab-rename.spec.ts`
