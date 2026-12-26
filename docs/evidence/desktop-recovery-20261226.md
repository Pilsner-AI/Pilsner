# Desktop navigation and recovery

The packaged Linux/X11 shell used an isolated profile, Xvfb and an explicit
sandbox-disabled test environment. Logs under host-wire-156/:

- desktop-windows-complete.log: three automatic renderer recoveries within
  one minute and refusal on the fourth. The host moved to a new endpoint;
  the previous endpoint could not regain control.
- desktop-host-parity-final.log: a CLI agent prefix, project and workspace
  opened the requested target. Automatic sign-in, draft retention after
  daemon restart and profile isolation passed.
- electron-browser-inventory-post-guard.log: a local browser page appeared
  only in the owning Rust workspace.

See [internal links](desktop-internal-navigation-20261226.md), [restored
geometry](desktop-native-window-state-20261226.md), [menu](desktop-terminal-menu-20261226.md)
and the [full window rerun](desktop-editor-targets-20261226.md). This does not
qualify an installed OS scheme, Wayland, signed native sandbox or another OS.
