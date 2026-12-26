# Packaged desktop directory launch

Pass an existing absolute directory to the Desktop executable, either by
itself or after `--open-project`. A launch request opens its own window,
including when Desktop is already running. Only the window's registered main
frame can consume its pending directory, and it can do so once. Closing the
window clears an unread request. The existing renderer chooses the host and
registers the project.

The offline Linux/X11 package smoke verified a cold launch and a real second
invocation with a separate profile and a bundled Rust host. Both projects
appeared in their new windows. With the renderer held before consumption,
sibling windows and an unregistered window at the app origin got no path;
the intended window got the exact path once. Files, missing directories and
relative arguments did not open another window. The seven pinned parser and
store tests passed. Separate packaged smoke tests passed for the existing
CLI agent, workspace and project commands and internal links.

Evidence: `desktop-open-project.log`, `desktop-open-project-unit.log`,
`desktop-open-project-regression-host.log` and
`desktop-open-project-regression-navigation.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
This tested the unpacked package with the sandbox disabled for Xvfb;
installed and other platform launches were not tested.
