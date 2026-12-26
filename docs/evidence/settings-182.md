# Settings follow-up

The local-owner settings handshake now advertises `daemonToolsConfig`.
The Rust daemon already accepted and persisted group edits; the missing
capability kept the client on the older master-switch-only UI. The Chromium
test now toggles the Schedules group, confirms it in the actual daemon
configuration, reloads and confirms it is still off, and verifies that
turning off Agent Tools disables the group controls.

The voice test observes a successful daemon reply before asserting that
the sheet closes. It uses synthetic values, verifies that an explicitly
saved key takes precedence over the environment fallback, reopens without
the key in the input, and verifies that clearing the loopback endpoint
keeps the saved-key flag. The browser does not dial a speech service.
The existing send-shortcut test passed unchanged on the focused rerun,
including restoring Enter and sending with the modifiers. It had failed
in earlier batches; this pass does not establish the cause of those failures.

The two-host fixture now keeps the selected endpoint and server ID
together. It also preserves the host registry for the reload under test
instead of letting the automatic fixture seed replace the secondary host
with the primary. The test checks the secondary host's file, live config
and running PID while changing its idle preference, then checks the
other host separately.

Chromium also verified that the Appearance preview reflects the committed
content font size immediately and after reload. This does not qualify
the uncommitted live-while-typing preview.

Run in the isolated `wire180` slot under the absolute Meshify launcher
with `PILSNER_OFFLINE=1`. The CLI, terminal worker and MCP server were built
with `cargo build --locked -j 6 -p pilsner-cli -p pilsner-terminal-worker
-p pilsner-mcp`. The browser served the fresh `settings-181/web` export
and used that build's CLI. Reproduce the focused check from the app root
with the installed Playwright browser and workspace dependencies:

```bash
playwright test --project browser \
  e2e/browser/{settings-persistence,settings-host-page,voice-settings,settings-toggle-tab-regression}.spec.ts \
  --grep "appearance preview|Agent Tools|env-pinned|idle agent release changes|send shortcut selection"
```

Logs and traces are in the SSD `build/pilsner/evidence/settings-182`
directory. The first combined retry passed three cases but still failed
the two-host fixture; the next combined run passed it, the committed
appearance preview, voice override, and send shortcut. The Agent Tools
case failed that run on a transient initial switch value. It passed the
dedicated rerun after waiting for the fresh host's disabled setting
before enabling it. Plugin-dependent notification and sidebar cases,
the remote updater fixture, and restart recovery remain unqualified.
