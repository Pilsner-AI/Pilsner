# Keyboard routing and desktop browser actions

The Chromium run exercised the production web renderer on a Rust host with
disposable homes and loopback services. It passed 38 of 41 cases. Passing
scenarios included shortcut capture and collision precedence, multistep
chords, printable input in Command Center, Tab and Shift+Tab routing,
composer focus, focused terminal pane placement, collapsed-sidebar pin and
archive actions, and workspace focus mode. Two plugin shortcut scenarios
and the archive case that overlaps a worktree teardown failed; these
failures remain open.

The focused Chromium suite also passed Ctrl+Z and Backspace in the
Command Center input. It verified that both edit the text without
closing the overlay or dispatching a workspace action.
The packaged Electron fixture verified that Tab retains the editable
Command Center input, Ctrl+Z reaches its native undo, and Escape closes the
overlay. The focused keyboard and action registry unit run passed 417 tests.

The unpacked Linux Electron package exercised real terminal menu accelerators,
physical browser tab shortcuts, and guest-to-host shortcut routing. The
guest fixture distinguished actual browser input from synthetic DOM events.
The same package was built with the production Electron overlay and run in
the `desk180` storage slot, in an offline Xvfb namespace with disposable
profiles. This does not qualify iOS keyboard claims, Android modal key
sources, macOS, Windows, or Wayland.

Click support is a separate opt-in: set both
`PILSNER_DESKTOP_BROWSER_AUTOMATION=1` and
`PILSNER_DESKTOP_BROWSER_ACTIONS=1`. A local Rust owner may send
`browser.automation.request` with `command: { command: "click", args:
{ browserId, ref } }`, using the selected tab's latest snapshot. Only a
single left click is supported. The broker refuses ambiguous registrations
before sending input. The focused desktop window checks its current tab,
renderer and snapshot before each input event. A click consumes the snapshot.

The rebuilt packaged host and renderer passed trusted input on a disposable
loopback button, malformed modifier refusal, wrong workspace and hidden-tab
refusal, stale snapshot refusal, and refusal while the workspace input was
composing. Observation-only mode rejects clicks, and the default mode serves
tab inventory without observation or actions. The composition fixture sent a DOM composition event; it did not
use a physical IME. Uploads, arbitrary evaluation, drag, scrolling, typing,
native file chooser or JS dialog handling, and routing a click among several
action-enabled windows remain outside the verified scope.

Raw logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence`. The broad Chromium log
is `keys-180-browser-final.log`; the packed terminal, geometry, and browser
guest logs are `desktop-180-electron-terminal-menu.log`,
`desktop-180-electron-window-state-final.log`, and
`desktop-180-electron-browser-profiles.log`. The dedicated edit and chord
rerun is `keys-180-editing-final.log`; the packaged editing log is
`keys-180-desktop-keyboard-single.log`. The unit run is `keys-180-unit.log`.
The browser click, observation-only and default-mode fixture logs are
`keys-180-desktop-click-final.log`, `keys-180-desktop-observe-only-final.log`,
and `keys-180-desktop-default-final.log`.
