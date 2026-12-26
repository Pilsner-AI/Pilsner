# Packaged browser profiles and guests

The local browser uses an Electron session per named profile. Tabs in
different workspaces keep separate registrations and inventory even when
they deliberately share the same profile and its browsing data. The shell
checks a guest's actual session and its owning window before registering
it. It reuses the pinned profile catalog, keyboard policy, and guest
preload, without granting guest pages host IPC or Node access.

The Linux/X11 unpacked package used disposable loopback guests and tested
local storage and cookies across two profiles, workspaces, and a full app
relaunch. Profile clear and removal left the separate default profile
intact. The same smoke verified scoped focus, Ctrl+L and a configured
shortcut from the guest, rejection of a synthetic DOM shortcut, denied
notification permissions, blocked application-scheme redirects, and
safe HTTP popup requests handed to the owning workspace as tabs.

The existing window-state, native guest reload, Rust workspace inventory,
and editor registry smokes also ran against the actual
`electron-builder --linux --dir --publish never` output.
The pinned browser suites passed 81 tests.

The supported route here is the local host. Remote host browser proxies,
real geometry/POST popup windows, native browser permission prompts,
macOS, Windows and installed Chromium sandbox behavior were not qualified.

Evidence under `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-browser-builder-serial-{browser-profiles,browser-inventory,window-state}.log`,
`desktop-browser-builder-editor-targets.log`, `desktop-browser-builder.log`,
and `desktop-browser-unit.log`.
