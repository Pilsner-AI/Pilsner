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

## Linux Chromium: workspace, editor, terminal and composer

The first broad run (browser-154-ui-first) recorded 138 passes, 105 failures
and 3 skips. Each line identifies full spec files with no failures or skips
in that report. Runs used different host revisions. Counts apply only to
the listed files, not every case in a mixed report.

| Evidence directory | Passed | Browser spec names (without .spec.ts) |
| --- | ---: | --- |
| `browser-154-ui-first` | 30 | command-center-workspace-management, composer-recall, explorer-pane-placement, new-workspace-meta-row-layout, responsive-shell-layout, sidebar-mobile-menu-sheets, split-pane-resize, terminal-alternate-screen, terminal-font-family, workspace-focus-mode, workspace-labels, workspace-switcher |
| `browser-154-index-fix` | 5 | command-center-file-search |
| `browser-154-branch-models` | 10 | sidebar-workspace-rename |
| `browser-155-recency` | 2 | command-center-scroll |
| `browser-155-isolated` | 11 | command-center-workspaces, sidebar-project-filter |
| `browser-154-terminal-zsh` | 2 | terminal-stuck-size |
| `browser-154-draft-preferences-final` | 3 | workspace-draft-thinking-preferences |
| `browser-155-composer-controls-final` | 41 | composer-autocomplete, composer-control-density, composer-escape-target, composer-whitespace |
| `browser-155-composer-review-final` | 15 | composer-diff-stat |
| `files-155-final` | 34 | file-editing, file-explorer-filter |
| `browser-155-workspace-scripts-hydration` | 7 | compact-workspace-header, workspace-scripts-menu-resize |
| `browser-155-offline-navigation` | 11 | offline-draft, workspace-navigation-regression |

The changes cover real PTY input on a fresh zsh home, shortened terminal
snapshots, workspace creation and last-prompt timestamps, Git observations
shared between sockets, review hunk headers, immediate explorer index
refresh and read-only large previews. Fixtures use mock providers and private
workspaces. Tests requiring an empty directory get a fresh daemon so earlier
archives do not affect the results.

The 14 ordinary chat-outline cases passed (browser-154-outline-repair).
Two plugin-dependent cases did not. The archived-host scenario requiring
an older published host and the skipped attachment scenario remain open.
No complete-file credit was taken for those mixed files.

The provider updater test captured 24 frames accepted by the pinned outbound
decoder. It exercised progress, reconnect, failed-update clearing and
owner-only dispatch of a local fixture command. No live vendor installation
was attempted.

## Sidebar, launchers and provider selection

- `browser-155-side-final/report.json`: 24/24, including all eleven cases in
  sidebar-collapsed-peek, sidebar-reorder and sidebar-ungrouped.
- `providers-155/verified.log`: 16 passed and one skipped. Full files:
  provider-catalog-icons, custom-model-removal, model-search-across-providers
  and provider-page-in-flight. The mixed provider-removal file remains open.
- `browser-155-launcher-sidebar/final-run.log`: 15 passed and two skipped.
  The full launcher-tab file passed. The skipped sidebar-nav-settings
  cases require arbitrary plugins.
- `browser-155-views/report.json`: 82/85 passed together. Two review cases
  and one file autosave case missed deadlines. All three passed unchanged
  with tracing in browser-155-deadlines. The broad run was not clean.

## Rewind

The complete agent-message-rewind file passed all four cases, including a
second client, reload, archive, unarchive and reconnect. The fixture uses the
archived-agent route and leaves another agent active so closing the subject
does not archive its entire workspace. See
`browser-155-rewind-and-submission/rewind-with-sibling.log`.

The initial rewind-menu.ui-contract run passed four of seven. The Rust Mock
now emits a timed cycle heading, supports bounded refusal messages and
implements the pinned Mock's three rewind modes. In files-only mode the
synthetic provider checks the target but has no disk edits to reverse. The
combined mode also retires the conversation. This matches the behavior in
the pinned mock-load-test-agent.ts; these tests do not qualify file recovery
for a real provider. `browser-156-rewind-menu-2/report.json` passed all seven,
including retained drafts, Command Center controls and failure notifications.

The integrated production export `web-156-967c6d26` passed the asset-size
check. Its `browser-156-integrated/report.json` recorded 79 passes, no
failures or retries and one plugin-only skip. Submission (29), rewind (4),
rewind menus (7), closing fences (10), pagination (11), resume (6) and sync
retry (2) passed in full. Chat Find passed ten cases; its mixed file remains
open. See [submission](mock-submission-rewind-20261226.md) and
[timeline](timeline-browser-20261226.md) for individual fixes and fixtures.

The complete browser-153 host report also has zero skips, retries and
failures for these full spec files: `appearance-font-family.spec.ts`,
`archive-tab.spec.ts`, `keyboard-shortcut-sequence.spec.ts`,
`new-workspace-entry.spec.ts`, `settings-navigation.spec.ts`,
`settings-toggle-tab-regression.spec.ts`, and `startup-loading.spec.ts`.
Their report is `browser-153-host/report.json`.

Additional complete reports with zero skips, retries and failures covered
`chat-outline.spec.ts`, `composer-attachments.spec.ts`,
`settings-host-page.spec.ts`, `sidebar-settings-places.spec.ts`,
`usage-modal.spec.ts`, `usage-sidebar-item.spec.ts`,
`agent-tab-image-stability.spec.ts`, and the focused
`agent-consecutive-turns.spec.ts` runs. Their reports are under
`browser-154-git-outline`, `browser-154-ui-first`, `browser-157-settings`,
`browser-157-usage`, `browser-159-cleanup`, and `browser-159-composer`.
