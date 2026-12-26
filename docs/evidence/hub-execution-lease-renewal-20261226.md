# Hub execution WebSocket lease renewal

The execution WebSocket used to close on the first normal worker heartbeat.
The Hub renewed the same lease, but the daemon compared the new expiration
time with the one recorded at admission.

The daemon now asks the registered Hub to verify the same worker, run and
lease token, compares the workspace, agent settings and prompt to the original
scope, and records the Hub's current expiration time. It still checks that the
local registration and checkout are unchanged and that the confirmed deadline
is in the future. The existing HTTP worker protocol is unchanged.

Run the isolated regression with `python3 -B tests/hub_execution_wire_fixture.py
--renewal <pilsner-binary> <node-binary> <node-dependency-root>`. The Hub binary
must be next to the CLI. The fixture checks a validation request, sends the
same running report as a worker heartbeat, checks another request, waits past
the original lease deadline, and checks a third request on the same socket.
Then it revokes the worker and waits for the socket to close.

The baseline binary at `150281a8` closed during the first validation
after the heartbeat. The patched binary completed the journey, including
revocation. Formatting, the locked CLI and Hub build, and strict daemon
Clippy for all targets passed. Logs are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/`:
`hub-execution-renewal-156-baseline.log`,
`hub-execution-renewal-156-journey.log`,
`hub-execution-renewal-156-build.log` and
`hub-execution-renewal-156-clippy.log`.

The fixture uses Rust Hub and daemon binaries on loopback with a temporary
SQLite database. It does not cover automatic agent recovery after reconnect.
