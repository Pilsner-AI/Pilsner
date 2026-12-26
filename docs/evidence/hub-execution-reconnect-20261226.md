# Hub execution WebSocket reconnect

A new socket admitted for a live Hub execution can recover the existing agent
without replaying its creation request. The daemon finds the agent through a
private receipt created in the same transaction as the initial agent and prompt.
The receipt belongs to the worker and execution. Recovery checks the current
lease, workspace, checkout and provider, then emits the existing agent snapshot
and continues with live events. Interrupt and archive still use their own
authorization checks and match the admitted execution ID.

An ordinary agent creation receipt cannot authorize recovery. If an older daemon
left only an ordinary receipt at the same key, the new daemon refuses to start a
second agent. The receipt does not replay stream events missed while the socket
was closed.

Run `python3 -B tests/hub_execution_wire_fixture.py --reconnect <pilsner-binary>
<node-binary> <node-dependency-root>` in the offline development launcher. The
fixture starts an isolated Rust Hub and daemon, pauses reads on the original
socket until its synthetic provider records the first turn, then drops the
socket before reading the create response. It verifies automatic reattachment,
interrupt and live stream delivery before a create replay, reuse of the original
agent ID, archive, denial of control from an unrelated execution, and exactly
one provider turn. The baseline at `f52d0c5b` timed out waiting for the
reattachment snapshot; the patched binary passed. The lease renewal regression,
all 29 host storage tests, the locked CLI and Hub build, formatting, and strict
daemon and storage Clippy also passed.

Logs are under `/srv/meshify/.meshify-work/build/pilsner/evidence/` with the prefix
`hub-execution-reconnect-156-`. The loopback test uses SQLite, temporary homes and
a synthetic provider.
