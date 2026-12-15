# Rust SDK connections

`Client::connect` accepts direct `ws://` and `wss://` endpoints for Pilsner and
the pinned Paseo 0.20.1 and 0.21.3 hosts. It uses protocol version 1 and
advertises the two hello-rejection capabilities. It does not request binary
or compressed frame codecs. `Client.info` contains the negotiated server info.

Use `Auth::None` for a host that permits unauthenticated local connections,
`Auth::Local` for a local credential, or `Auth::Password` for a password. A
password compatible with the older bearer format is also sent in the upgrade
header. Failure reports distinguish upgrade, authentication, hello timeout,
rejection, and version mismatch; `ConnectionError` can be downcast from the
returned error. Host-provided rejection text is bounded and redacts the
credential supplied for the hello.

Direct WebSockets permit frames and messages up to the pinned 100 MiB limit.
The separately framed SSH protocol keeps its 4 MiB limit. Use `send_session`
and `recv` for an upstream session message; `request` and `request_keyed`
remain Pilsner RPC methods. There is no automatic authentication retry.
