# Packaged Desktop editor targets

The Pilsner shell packages the pinned desktop editor registry and its icons.
Only a registered main frame at the bundled application origin can query
or invoke the editor bridge. Discovery filters out non-executable files
and directories. Launches keep workspace paths, file paths, lines and
columns in separate arguments and remove desktop runtime controls from
the child environment.

In an isolated Linux profile, the packaged test discovered the 21 editor
launchers in registry order and used fake executables to verify each
command and its exact arguments. It also checked directory-only opening,
system default and file-manager opening through a fake `xdg-open`, refusal
of invalid targets and paths, and refusal from an unregistered renderer
at the same bundled origin. No installed editors or real user files
were used. All 34 editor registry and runtime tests passed, including
simulated platform-specific behavior. Native Finder, Xcode and Windows
launchers were not tested.

The window-state smoke now reopens the same profile before its browser
checks so the Settings overlay from the earlier zoom and reload checks
cannot intercept workspace controls. The full packaged window state,
browser tab shortcuts and Force Reload, browser inventory, renderer
recovery, navigation, and terminal menu smokes passed.

Logs are in `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-editor-targets-authorized.log`, `desktop-editor-unit.log`,
and `desktop-editor-final-*.log`. The same editor smoke passed against
the unpacked output from `electron-builder --linux --dir --publish never`
(`desktop-editor-builder.log` and `desktop-editor-builder-smoke.log`).
The builder fixture omitted the optional native projection engine. These
runs used Linux/X11 in an offline workstation sandbox rather than an
installed Chromium sandbox.
