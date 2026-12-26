# Packaged desktop dialogs

The bundled Desktop renderer can ask for confirmation, ask with a checkbox,
or open a native file or directory picker. Each request belongs to the
registered main frame of its own window. An unregistered window at the
application origin cannot show a dialog.

The offline Linux/X11 package smoke used native key events to accept and
cancel a confirmation, accept a checked checkbox, and cancel a directory
picker. It also tested refusal for an unregistered renderer. The fixture
ran with a separate client-only profile and did not touch real user files.

Evidence: `desktop-native-dialogs.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
Installed portal backends and other platforms were not tested.
