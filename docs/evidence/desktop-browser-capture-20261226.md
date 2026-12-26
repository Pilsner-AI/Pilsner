# Packaged browser element capture

The trusted workspace renderer can capture a bounded PNG region of
its selected browser guest and copy it with optional text to the native
clipboard. Capture checks the current tab and workspace before and after
the screenshot. Copy accepts bounded PNG content, and rejected content
does not clear the clipboard.

The packaged Linux/X11 smoke captured a 50 by 30 region from a disposable
loopback guest, refused an oversized rectangle and a guest from another
workspace, and read back the native clipboard text and image. Existing
browser profile, permissions, popup, and keyboard checks also passed.
All five pinned browser capture tests passed.

Logs under `/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`:
`desktop-browser-capture-final.log` and `desktop-browser-capture-unit.log`.
The test used an unpacked package in an offline Xvfb sandbox.
