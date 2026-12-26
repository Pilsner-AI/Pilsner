# Packaged desktop browser observation

Start Desktop with `PILSNER_DESKTOP_BROWSER_AUTOMATION=1` to allow local
owner clients to request an accessibility snapshot or wait for visible text
or a URL fragment. A browser tab must be selected in its workspace and use
the local browser partition. The default Desktop still serves tab inventory.

The local wire request is `browser.automation.request`. It contains a
`requestId`, a `workspaceId`, and a `command` with `command: "snapshot"` or
`command: "wait"`. Both take `args.browserId` from tab inventory. A wait
also takes exactly one of `args.text` or `args.url` and can specify
`args.timeoutMs` up to 5,000. Successful replies use
`browser.automation.response`.

The daemon dispatches only to Desktop ticket subscriptions that advertise
the requested command. It checks the local owner and the workspace before
and after dispatch. Desktop checks its own main frame, selected guest and
host. It runs fixed scripts in an isolated browser world. A snapshot does
not use editable form values as control names.

This scope covers ARIA snapshots and waits. Native pointer input, arbitrary
evaluation, uploads, remote-host tabs and other platforms are outside it.

The unpacked Linux/X11 smoke queried the real bundled daemon and a loopback
guest. It verified ARIA refs, text and URL waits, timeouts, default-off
behavior, hidden tabs, other workspaces and hosts, and refusal of arbitrary
evaluation. The daemon test also rejected a Desktop ticket used as an owner
credential and a response naming the wrong workspace. All 83 Desktop
snapshot/service tests passed. The Xvfb run disabled the Chromium sandbox.

Evidence: `desktop-browser-observe-package.log`,
`desktop-browser-observe-default.log`, `desktop-browser-observe-rust-final.log`
and `desktop-browser-observe-unit.log` under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
