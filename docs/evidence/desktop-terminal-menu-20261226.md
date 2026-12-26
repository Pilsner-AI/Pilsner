# Packaged desktop terminal menu and keyboard

The terminal context menu now reads the selection from xterm's terminal
buffer. Copy is available when the terminal has selected text, and the native
menu copies that text to the system clipboard. Native Paste delivers a
Chromium paste event to the terminal window without exposing the clipboard
through a new renderer read API.

The offline Linux/X11 unpacked package used a real Rust daemon, terminal
worker and PTY. Physical X11 keys opened a terminal, chose Copy and Paste
from the native menu, copied selected terminal text with Ctrl+C, and pasted
text with Ctrl+V. Without a selection, Ctrl+C delivered SIGINT to a foreground
process. Ctrl+F opened the terminal Find field, where ordinary Ctrl+C also
copied selected text. The native menu disabled Copy without a selection.

The terminal runtime and paste suites passed 38 tests. The renderer export
was rebuilt from the current sources. This qualification did not use an
installed OS sandbox, clipboard images, Wayland, macOS, or Windows.

Evidence: `desktop-terminal-verified-terminal-menu.log`,
`desktop-terminal-unit.log`, and `desktop-terminal-web-current.log` in
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
