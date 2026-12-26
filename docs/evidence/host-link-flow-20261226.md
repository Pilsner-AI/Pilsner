# Host link flow control

An owner can request receiver acknowledgements with
`hosts.link.open.request` and `flowControl: true`. Each link has a worker,
a four-frame input queue, and one reply at a time awaiting credit. The
receiver acknowledges the implicit one-based frame ordinal using the
existing `hosts.link.ack.request` envelope. An acknowledgement for a
different link, a future frame, or a frame already acknowledged grants no
credit. Legacy clients can omit the option and retain the same wire format.

Overfull input and unacknowledged output close only the affected link.
The owner session owns the link and its worker: explicit release or
disconnect cancels that worker and discards pending frames. Reconnect
opens a new link with a new ID and fresh credit; queued operations are
not replayed. Access is checked before forwarding results and while idle
or waiting for credit. The existing read-only capability ceiling remains.

The live Rust loopback test uses two links on one root WebSocket to
verify that a held acknowledgement does not starve its sibling. It also
checks input overflow, acknowledgement timeout, revocation while idle,
and isolation from stale frames after reconnect. Reproduce with
`cargo test --locked -p pilsner-daemon --test paired_hosts`.
`PILSNER_HOST_LINK_CAPTURE` can save synthetic frames for
`tests/host_link_session_codec.mjs` to check against both frozen SDK codecs.

Evidence is under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-link-flow-157/`.
The compatibility link stays text-only and one-hop. This does not
qualify large binary transfers or a real remote deployment.
