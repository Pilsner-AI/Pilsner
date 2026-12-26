# Packaged desktop preferences

The bundled Desktop app uses the inherited preferences store and its three
commands: read, patch, and one-time import of legacy renderer settings.
Only a registered main frame can invoke them. Each `PILSNER_HOME` uses its
own profile; preferences are replaced atomically with mode `0600` on Linux.

The unpacked Linux/X11 fixture migrated legacy values, changed update,
notification and daemon preferences, and confirmed they persisted. Two homes
ran at the same time under one XDG configuration root and retained different
values after one restarted. An unregistered renderer at the application
origin could not read or patch preferences. The 19 settings and command tests
also passed. This verifies preference storage and access; it does not qualify
the updater, daemon lifecycle, or OS sound behavior.

Evidence: `desktop-settings-packaged.log` and `desktop-settings-unit.log`
under `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
