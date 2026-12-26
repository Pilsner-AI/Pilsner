# Chat and workspace regression checks, 2026-12-26

The browser checks used Chromium against a Rust CLI with a neighboring
terminal worker, disposable homes and a synthetic provider. Each named
suite below passed in full. Other cases in the same runs are not implied.

- `browser-159-composer/report.json`: agent-relative-time,
  assistant-message-render-limit, assistant-selection-copy, bottom-sheet-reopen,
  composer-focus, content-width, file-view-scroll, icon-button-focus-ring,
  markdown-relative-links, pane-find, user-message-preview,
  workspace-agent-tab-tooltip, workspace-split-header,
  workspace-tab-switcher-rename and workspace-tabs-wheel-scroll.
- `browser-161-turn/report.json`: agent-turn-end, composer-email-mentions
  and keyboard-chord-modifier-step. The test now observes the submitted
  user row independently from the mock's reply. Shortcut overrides use the
  same Pilsner storage key as Settings. Two consecutive-turn frame checks
  in this run still show a 149 pixel scroll change.
- `browser-162-compact/report.json`: all seven assistant-file-link-tooltip
  and compact-workspace-sheet cases. The Pilsner preload supplies a pinned
  local server ID independently of the old launcher. The test creates
  nested agents through owner MCP, not reserved parent labels.
- `browser-tool-overview-final` in the Hub worker target: eight tool
  overview cases on a profiling bundle with the production Wasm engine.
  The long-output test uses the exact Read action so reasoning containing
  the word "read" cannot receive the click.

The Rust process fixtures in `tests/structured_timeline_journey.py`
exercised Codex and ACP protocol adapters plus the in-process Mock.
Both pinned decoders accepted the live and saved events, including tool
identities, sub-agents, plan, todo, search, read, fetch, edit, write, shell
and unknown tool shapes. An unsubscribed observer received no transcript.
The current pin verified that the completed model metric matches canonical
and projected history. The older decoder tolerated the additional fields.
See `wire-161-metrics.log` and `host-162-integrated.log`. These are local
protocol checks and do not exercise a paid provider account.
