# Terminal session bridge

The bridge maps the terminal protocol from the Paseo v0.21.3
[baseline](../../docs/upstream.md) onto the existing Pilsner PTY worker.
The host creates one bridge per authenticated WebSocket and uses the
access classification helpers before forwarding requests. Pass a verified
workspace directory for workspace-scoped operations and share one catalog
across connections.

Text responses include the outer session envelope. Send attach frames in
returned order: acknowledgment, initial replay if requested, then live
frames from `recv()`. Input and resize binary frames address only slots
on the current socket. Releasing a subscription or dropping the bridge
leaves the underlying terminal running. Explicit kill closes it; a natural
exit ends live observation while the worker retains its last screen.

The adapter implements both the chunked replay capability and the older
single restore frame, bounded replay and input, ANSI or plain capture,
terminal collections, and size claims. Titles and workspace associations
recorded by the bridge last for the host process. The worker does not
expose mouse modes, palette queries, or agent hooks through this bridge.
