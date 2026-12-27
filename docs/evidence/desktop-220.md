# Electron guest prompt and development icon

The Linux Electron 44.12.2 package from [desktop-215](desktop-215.md)
was reused with only the browser feature bundle rebuilt from this
worktree (base `6e9d752c`). Attempts that replaced the full launcher
bundle did not hydrate the older packaged renderer reliably; the
result below qualifies the isolated browser feature repack.

An opt-in click on the selected guest now handles a synchronous
`prompt()`: the guest receives `null` and the result reports a
dismissed prompt. The fixed program runs only during the scoped click,
restores the original property when the click finishes, and schedules
restoration if the debugger disconnects. The renderer still cannot
send arbitrary JavaScript. The real guest smoke passed alert, confirm,
prompt, click concurrency, workspace ownership, viewport PNG, bounded
wait, and arbitrary-script refusal. All seven scoped debugger tests
passed. Electron still navigated away after running the activated
guest's `beforeunload` handler and emitted no dialog. This change
does not claim to cancel that navigation.

The existing stamp resolver generated a real 1024 x 1024 PNG on
Linux for label `Desktop-220`. The image changed in the stamp strip,
retained a control pixel outside the strip, and was reused from cache.
Packaged mode returned the base image. The workstation had ImageMagick
7.1.2 libraries but no CLI binary, so a disposable command adapter
invoked the installed ImageMagick command implementation. This verifies
actual image output and cache behavior, not installation of the CLI or
a development window's native icon property. Packaged X11 icon
registration was verified in desktop-215.

Artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/desktop-220/`:
`final-click.log`, `unit.log`, `icon.log`, and
`icon-cache/icon-stamp-v4-icon-dev-desktop-220.png`.
