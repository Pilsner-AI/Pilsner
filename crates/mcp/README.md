# Pilsner MCP

Configure an MCP client to run `pilsner-mcp --home PATH` over standard I/O.
If the Pilsner CLI is outside PATH, pass `--cli FULL_PATH` or set
`PILSNER_CLI`. Start the local Pilsner daemon with the same home first.

The server advertises tools for host status, project and workspace discovery,
agent inspection and timelines, and starting, prompting or stopping agents.
Those tools use the same local credentials and host operations as the Pilsner
CLI. The selected home is fixed for the session. Tools cannot run arbitrary
RPC methods, execute a shell command, or override the host.

Use `list_workspaces` to search by query, project ID or directory. It
returns up to 20 active results by default (maximum 100), plus totalCount
and hasMore. Pass includeBackground to include background workspaces.
An explicit archived flag retains the older list response shape.

`inspect_workspace`, `rename_workspace` and `update_workspace` select a
workspace by ID. You may omit the ID if the companion was launched with
`--workspace-id` or `PILSNER_WORKSPACE_ID`. Provider processes inherit the
workspace ID from the daemon. A shared checkout path never selects a
workspace implicitly. Title and metadata changes commit together; a null
title restores the derived name and a null metadata value removes that key.

`get_agent_status` and `update_agent` take an exact agent ID or unique
prefix. Update accepts a name and string labels. Runtime settings and
reserved parent labels cannot be changed with this tool. These local MCP
tools return their structured fields at the top level on recent clients.

The connection speaks newline-delimited JSON-RPC and negotiates an MCP
protocol version on initialize. Incoming messages are limited to 128 KiB,
and oversized input ends the connection. CLI calls have a 10-second deadline
and bounded output. Notifications receive no reply and never invoke the CLI.
