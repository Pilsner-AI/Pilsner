# Rust SDK connections

`Client::connect` accepts direct `ws://` and `wss://` endpoints for Pilsner and
the pinned Paseo 0.20.1 and 0.21.3 hosts. It uses protocol version 1 and
advertises hello rejection, binary chunking and raw DEFLATE. The first
handshake is uncompressed. Chunking and compression activate independently
based on `Client.info`; an older host advertising neither stays unframed.
Reads resume across cancellation, even during a decode. An interrupted
write may leave an incomplete message, so reconnect before sending again.
The [direct framing contract](protocol.md) describes the size limits.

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

For terminal and transfer streams, use a dedicated direct connection.
`recv_frame` returns `Incoming::Json` or `Incoming::Binary` in wire order.
`send_binary` accepts a complete protocol frame; the 100 MiB message bound
also applies to binary data. Terminal input starts with byte 2 and the slot
from that connection's subscribe reply. Output starts with byte 1 and the
same slot. Do not reuse a slot across reconnects. The original `recv` and
JSON RPC helpers skip intervening binary frames. SSH v1 carries JSON only
and refuses binary sends.

`Client::wait_for_finish(agent, timeout)` waits on either transport. Supply
`None` for an unbounded wait or a positive duration of at most 2,147,483,647
milliseconds. A finite wait allows five extra seconds for the host's reply.
`FinishStatus::Timeout` is the host's observation; it does not interrupt
work. Transport errors are reported separately. Pilsner hosts advertising
`pilsnerFinishRecord` can include the original agent record in the final
snapshot, subject to an additional agent read check. This preserves CLI
session fields without fetching a potentially newer turn.
