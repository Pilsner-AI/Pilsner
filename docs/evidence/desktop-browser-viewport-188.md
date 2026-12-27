# Desktop browser viewport capture

With `PILSNER_DESKTOP_BROWSER_AUTOMATION=1`, a local automation client can
request the visible viewport of the active browser guest in the selected
workspace. The Desktop broker still requires a Desktop ticket. The main
process checks the renderer, local host, workspace and guest ownership before
capture, then checks that the selection and guest navigation stayed stable.
Only viewport capture is supported. The original PNG must fit 4,194,304
pixels, 4,096 pixels on either edge, and 180 KiB before Base64 encoding.

The Rust broker test is `cargo test --locked -p pilsner-daemon --test browser_hosts`.
It exercises ticket and workspace scoping, and accepts a viewport result only
when the reported dimensions agree with the PNG header.

For the Linux package smoke, copy the package from
`evidence/keys-180-desktop-package/linux-unpacked`, replace
`resources/bin/pilsner` with the rebuilt Rust CLI, and repack its ASAR with
`apps/desktop/browser.cjs` and `apps/desktop/preload.cjs`. Run
`apps/workspace/scripts/smoke-desktop-browser-inventory.mjs` under the
workstation launcher and Xvfb with that package executable and rebuilt CLI.
The default run tests that automation is off; the `--observe` run verifies
the PNG decodes to a pixel from the disposable loopback page and refuses
oversized, full-page, hidden, cross-workspace and cross-host requests.
Both runs passed; the logs are `desktop-188-browser-viewport-default.log`
and `desktop-188-browser-viewport-observe.log`.

This fixture does not qualify full-page capture, scripted input, CDP queues,
JavaScript dialogs, or other desktop platforms.
