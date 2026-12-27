# Archived agent selection at 77f86d8e

An isolated Chromium trace showed the host returning the correct archived
agent, but the archive snapshot and repair code removed the explicitly
opened tab and left its active sibling in view. Reconciliation now retains
the explicit pin for an archived agent. Active tabs still close when their
agents are newly archived.

Four focused Chromium cases passed: opening an archive read-only, restoring
an individual agent without a loading flash, and closing newly archived tabs
across pages for both CLI and UI archive. The full Undo file passed 12 of 14
with one worker and no retries. Tabs disappearing while Undo is held and a
loading flash when restoring multiple agents remain open. Checkout retention
and queued rearchive still pass.

The Rust create and run paths bind the caller to its launch workspace.
Starting a new workspace through run is limited to an unbound session; the
cross-workspace fixture cannot use it to obtain child attribution or a
completion subscription. No authorization changes were made.

Reports in `/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`archive-selection-browser.json`, `archive-selection-integrated.json`.
