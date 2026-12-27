# Settings in Chromium and packaged Desktop

Chromium used the fresh production renderer and a disposable local Rust host.
At 1440 and 390 px, the old Files route opened Chat & panes, offered Source
for a stale panel association, and forgot the association across reload.
The Vim switch persisted at both widths. The source-editor journey also
passed NORMAL and INSERT mode and cursor accessibility checks after Metro
resolved CodeMirror state and view to one runtime each.

At both widths, keyboard shortcut capture refused an unusable binding,
reported a collision, saved a replacement, and dispatched the user's
binding. The Rust host does not advertise automatic agent recovery:
the Daemon settings omitted the recovery switch and prompt at both widths.
The positive recovery flow on a supporting host was not exercised.

Separately, packaged Electron on Linux X11 saved and restored Open location
choices for Explorer files, pull requests, and service URLs at both widths.
Its browser profile smoke verified Ctrl+L and a configured shortcut from
the guest routed to its owning window, and that synthetic guest keyboard
events were ignored. Other window systems and native platforms were not tested.

Logs: `browser-final.log` (the Vim, Files, and recovery cases),
`shortcuts-v4.log`, `native-open-location-local.log`, and
`native-browser-shortcuts-x11.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/settings-browser-213/`.
