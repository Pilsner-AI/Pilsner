# Packaged desktop window controls

The packaged renderer can open an additional window for an existing local
project and use the native controls for its own window. Each request is
limited to the registered main frame. The project path is handed to the
new window once, through the existing pending project store.

The unpacked Linux/X11 smoke verified main-frame refusal, an invalid
project path, a successful renderer request to open a project, a native
resize notification, fullscreen and maximized state readback, and closing
only the requesting window. Twenty window manager and route tests passed.
The native menu, guest shortcuts, saved geometry and screen recovery
regressions also passed. Dock badge rendering and compositor-specific
window transitions were not tested.

Evidence: `desktop-window-controls.log`, `desktop-window-controls-unit.log`
and `desktop-window-controls-regression.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
