# Pilsner MCP

Configure an MCP client to run `pilsner-mcp --home PATH` over standard I/O.
If the Pilsner CLI is outside PATH, pass `--cli FULL_PATH` or set
`PILSNER_CLI`. Start the local Pilsner daemon with the same home first.

The server advertises tools for host status, project and workspace discovery,
agent inspection and timelines, and starting, prompting or stopping agents.
Those tools use the same local credentials and host operations as the Pilsner
CLI. The selected home is fixed for the session. Tools cannot run arbitrary
RPC methods, execute a shell command, or override the host.

The connection speaks newline-delimited JSON-RPC and negotiates an MCP
protocol version on initialize. Incoming messages are limited to 128 KiB,
and oversized input ends the connection. CLI calls have a 10-second deadline
and bounded output. Notifications receive no reply and never invoke the CLI.
