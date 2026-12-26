# Host link and browser registration wire behavior

The local owner can open a bounded, read-only logical host link. A link
belongs to its authenticated physical loopback socket and uses the existing
paired directory read allowlist and redaction. It cannot open another link,
run mutations, accept inner credentials, or use a sibling socket's route.
The daemon checks authority when receiving traffic and before returning data.

The Pilsner link does not negotiate upstream flow control. It accepts the
one-way acknowledgement without changing route state. Invitation-backed
outbound paired hosts retain their existing scoped transport.

Both pinned upstream versions register browser hosts with a broker.
Ordinary owner and visitor sessions receive a correlated forbidden error;
neither response creates a subscription. The subsequent [desktop broker
check](browser-host-broker-20261226.md) covers a browser socket using a
one-use desktop ticket and the limited tab inventory operation.

The `paired_hosts` integration test exercised link open, routed hello and
workspace read, nested link denial, cross-socket isolation, policy revocation,
and browser registration refusal. `tests/host_link_session_codec.mjs` decoded
the real captured frames using the Paseo 0.20.1 and 0.21.3 schemas.
Logs and sanitized capture are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
