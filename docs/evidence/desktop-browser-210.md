# Selected browser and debugger lifetime

The packaged Linux Electron 44.12.2 application passed default, observation
and click runs against the Rust host and a loopback page. The fresh renderer
restored its active guest after a workspace round trip. Changing workspace
canceled an admitted wait. Tests covered ARIA, text and URL waits, viewport
PNG pixels, trusted mouse events and selection consumption. They refused
cross-host, cross-workspace and hidden-tab input; a pending click excluded
a concurrent one. Native alerts were accepted and confirmations dismissed.

The adapter serializes debugger commands per guest. A dialog reply bypasses
the queue so a mouse command waiting for that same dialog can finish. A
preexisting debugger remains attached to its owner. All 118 focused unit
cases passed, including queued authorization changes and detachment recovery.

Electron's guest throws for prompt() and proceeds through beforeunload without
opening a dialog. These are observed host limitations. Neither a prompt shim
nor support for arbitrary script execution is implied. The broad IPC and
service inventory remains open until all supported operations are qualified.

Evidence: `desktop-browser-191/reselection-{default,observe,click}.log`,
`reselection-provenance.txt`, `native-dialogs-probe4.log`, `unit-final.log`
and `scoped-types.log` in the Meshify evidence directory.
