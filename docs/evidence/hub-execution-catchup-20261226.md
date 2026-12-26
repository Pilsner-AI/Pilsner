# Hub execution stream catch-up

The dedicated execution WebSocket accepts the optional
`x-pilsner-execution-after-seq` header. Send `0` to opt in from the start
of an execution. Opted-in stream frames carry the durable sequence as
`message.payload.seq`; reconnect with the sequence of the last stream frame
the client applied. Sequences are exclusive, specific to the admitted job's
agent, and can contain gaps for stored rows that have no execution stream
representation. The server denies a positive cursor unless the admitted
job already has an agent and the cursor is within that agent's history.

Replay follows the same durable timeline for past and future events.
Broadcast notifications wake the reader and never send a second copy of
an event. The daemon rechecks the execution lease and log permission and
keeps the original turn ID when rendering events. Connections that omit the
header retain the frozen envelope and its existing live-only behavior.
Older SDK schemas do not expose the optional sequence; a client opting in
must retain it from the raw stream envelope.

Run the isolated Rust Hub and daemon journey with
`tests/hub_execution_wire_fixture.py --catchup <pilsner-binary> <node-binary>
<node-dependency-root>`. The provider waits for test markers before writing
30 events while the consumer socket is disconnected, then writes another
event at the replay boundary and a final live event before completing the
same turn. A witness socket verifies the missed events were already available
before reconnect. The test checks exact ordered equality with that witness,
stable execution, agent and turn IDs, one provider start and an empty replay
after the final sequence. The fixture passed using the real Rust daemon,
Rust Hub, and one synthetic provider. Its logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/hub-execution-catchup-157/`.
