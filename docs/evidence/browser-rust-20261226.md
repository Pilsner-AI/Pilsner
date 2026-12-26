# Browser scenarios with the Rust daemon, 2026-12-26 UTC

Playwright Chromium, two workers, static Expo web export, dedicated temporary
homes and loopback, real Pilsner WebSockets, synthetic provider. Reports are
under `build/pilsner/evidence/` on the workstation.

`browser-153-first` had 21 passes and 55 failures. The next run
`browser-153-fixture-fix` passed all 4 archive-tab, 2 keyboard-shortcut-sequence,
and 11 new-workspace-entry scenarios. It passed 25 of 29 settings-navigation and
7 of 14 onboarding scenarios. Only complete suites count toward these rows.
`browser-153-drafts` repeated the unsent draft restoration scenario 10 times
without a failure. The initial draft miss remains part of the history.

The setup client archives only workspaces under a fixture-owned project when
the Rust daemon refuses deletion of a populated project. It checks that no
active workspaces remain. The worker's temporary database owns archived data.
The per-test leak check remains active. A test bridge resolves each live
daemon's private credential from its own runtime directory at connection time.
No vendor account, physical device or live relay qualification is implied.

The rebuilt production export in `browser-153-rebuilt` passed 55 of 60
cases, including all 29 settings navigation scenarios (direct, URI, wrong
password retry, keyboard, compact and phone). The archive draft miss recurred;
that file was reopened for the checkpoint fix. Three running-agent cases
completed their UI assertions but failed cleanup, and the separate Metro
development origin did not receive a host ticket. Those files remain open.

The app now drains pending draft checkpoints before closing a single agent
or a batch. Fixture cleanup cancels active mock agents before archiving a
workspace. The auth bridge is scoped to the actual local test origin, including
the distinct Metro development server. All nine focused cases passed in
`browser-153-archive-flush`. The complete `browser-153-host/report.json`
run passed all 60 cases across eight files, with zero skips, retries or
failures. That run includes all archive-tab, settings-toggle-tab-regression
and startup-loading cases.

`browser-153-setup-3/report.json` passed the full 14-case onboarding file.
The compact layout now inherits the selected appearance in the setup portal,
and tool and skill writes no longer race the same host configuration lock.
A temporary Rust relay binds to loopback for the phone step. The test enables
the configured endpoint and reveals a one-use invitation; there is no physical
phone in the fixture. Synthetic Claude history is explicitly scoped to the
fixture home. These tests do not exercise live provider accounts.

`npm-153-clean.log` and `client-153-clean-rebuild.log` cover a clean npm
installation, Axios 1.22.0 resolution, the generated ACP catalog, the production
web export, size limits, type checking and a browser rendering check.
`desktop-154-package.log` records agreement between the Rust native and Wasm
engines and the four packaged host executable byte checks. The first launch
selected Wayland without a compositor. Using X11 in the private Xvfb display,
`desktop-154-host-x11.log` passed agent, workspace and project routing,
profile isolation, automatic authentication, live sync and restart with an
unsent draft.
