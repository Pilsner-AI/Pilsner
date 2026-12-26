# Local desktop network tunnel

The Rust daemon implements the pinned `network.tunnel.create_ticket.request`
and `tunnel_hello` protocol on its application WebSocket. Only a local
desktop control socket authenticated with a one-use desktop ticket can
request a browser tunnel ticket. Tunnel tickets expire after ten seconds,
can be spent once, and are bound to that control connection. Owner
disconnection, policy refusal, daemon stop, and the tunnel lifetime
limit end the tunnel and its streams.

The feature is off by default. The daemon advertises it only on an
authorized desktop connection and only when the owner starts a loopback
listener with `PILSNER_BROWSER_TUNNEL_TARGETS` set to a comma-separated
list of exact numeric loopback socket addresses. There is no arbitrary
DNS lookup, network fallback, routed socket support, or TLS interception.
Incoming and outgoing stream data are bounded by frame, stream and
connection limits. The packaged browser still does not enable host
partitions until its desktop proxy controller is wired to this transport.

The Rust tests exercise exact destination selection, ticket expiry,
single redemption, and owner lease revocation. The offline smoke uses
the pinned JavaScript codec and disposable local HTTP fixtures to check
two independent streams, flow control, and tunnel closure.
Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/host-wire-156/`.
