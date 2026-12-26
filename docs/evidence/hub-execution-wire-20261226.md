# Hub execution WebSocket envelope qualification

The Rust host accepts the frozen Hub execution envelopes on a dedicated
Unix loopback endpoint, `/ws/hub-execution`. A socket must present the
private daemon bearer, execution ID and current Hub lease. The daemon
resolves its private local Hub registration and asks the approved Hub to
verify the exact worker, job, workspace, lease and deadline. The workspace
must remain active and bound to the same checkout. Browser origins and
ordinary WebSocket sessions cannot use this authority. The worker's
outbound credential by itself does not authorize an inbound socket.

The adapter only launches the plain, fresh agent bound to that lease. It
matches the approved prompt, provider settings and workspace; it refuses
worktree creation, arbitrary environment variables, tool and MCP overrides,
continuations, structured outputs and attachments. Interrupt and archive
are restricted to the resulting execution agent. The adapter checks the
binding again before requests and periodically while observing the stream.
The existing Rust HTTP connector remains unchanged. This does not emulate
the commercial Hub's distinct relationship transport handshake.

The loopback fixture ran the real Rust Hub, Rust daemon and an isolated
Codex protocol stub. Both frozen Paseo 0.20.1 and 0.21.3 schemas encoded the
three requests and decoded their three responses plus live stream and
snapshot update frames. The journey checked valid and invalid validation,
idempotent creation, live assistant output, interrupt and archive, rejected
scope changes, denied browser and invalid credentials, and closed sockets
after lease completion or worker revocation.

Reproduce with `tests/hub_execution_wire_fixture.py` using the built CLI
and sibling Hub binaries, Node, the dependency root and both pinned
checkouts. Evidence: `/srv/meshify/.meshify-work/build/pilsner/evidence/hub-execution-wire-156-final.log`.
No vendor accounts, remote services or publication were used.
