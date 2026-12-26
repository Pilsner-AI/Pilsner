# Desktop browser host registration and inventory

The Rust daemon accepts the pinned browser-host registration request on an
authenticated loopback browser socket admitted with a one-use desktop ticket.
A raw runtime owner connection cannot impersonate a browser host. An explicitly
registered socket owns its subscription, receives its own requests, and may
answer only its own in-flight request IDs.

The local owner can request tab inventory with the Pilsner-only
`browser.tabs.list.request` operation. The daemon resolves the workspace and
checks policy for both parties. It forwards the pinned `list_tabs` command and
returns only rows attributed to the requested workspace. Limits apply to
registrations, queued and in-flight work, and message sizes. A request times
out after 15 seconds. Releasing a subscription or disconnecting drops pending
replies.

The daemon does not advertise a full browser automation capability. Navigation,
script evaluation, uploads, and all other browser commands remain unavailable.
Browser tool injection remains disabled.

The Rust integration test used real loopback WebSockets and disposable desktop
tickets. A synthetic browser host supplied two fixture rows; only the scoped
row was returned. A sibling socket could not complete the request, and
releasing the subscription resolved pending work as unavailable. This test
did not launch Electron or browse any external page. Both pinned Paseo codecs
decoded the captured positive registration and command exchange.

Evidence:
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`
(`browser-broker-verified.log`, `browser-codec.log`).
