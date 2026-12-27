# Desktop native entrypoints

`pilsner-desktop --pilsner-cli` now forwards arguments and streams directly
to the bundled Rust executable. It preserves the child's exit code and
leaves ordinary Desktop launch arguments in the default startup path. The
packaged launcher resolves the Rust binary relative to Electron resources;
a development override must be absolute and cannot replace the packaged
binary.

The smoke test repacks a disposable copy of the Linux ASAR as described in
[desktop command installation](desktop-cli-188.md). It compares `--version`
and invalid-command results with the direct native binary. It exercises the
development override through the real stdio bridge, records the exact
arguments for a home and executable path with spaces, and then opens the
packaged renderer on that same isolated daemon. It verifies the runtime
endpoint belongs to the selected home and remains active after Electron exits.
The disposable daemon is explicitly stopped during cleanup.

Under the workstation launcher and Xvfb, run
`node apps/workspace/scripts/smoke-desktop-native-entry.mjs PACKAGE_EXECUTABLE "$PWD/apps/desktop"`.
The successful run is recorded in `desktop-188-native-entry.log`. This
qualifies Linux native resolution, startup, and passthrough. The upstream
JavaScript entrypoint implementation, platform-specific runtime paths, and
arbitrary external CLI invocations from the renderer remain separate.
