# Pilsner MCP

Configure an MCP client to run `pilsner-mcp --home PATH` over standard I/O.
If the Pilsner CLI is outside PATH, pass `--cli FULL_PATH` or set
`PILSNER_CLI`. Start the local Pilsner daemon with the same home first.

The server advertises tools for host status, provider and workspace discovery,
supervised scripts, agent inspection and timelines, and starting, prompting
or stopping agents.
Those tools use the same local credentials and host operations as the Pilsner
CLI. The selected home is fixed for the session. Tools cannot run arbitrary
RPC methods, execute a shell command, or override the host.

Use `list_workspaces` to search by query, project ID or directory. It
returns up to 20 active results by default (maximum 100), plus totalCount
and hasMore. Pass includeBackground to include background workspaces.
Use `list_agents` for compact summaries. Filter by workspaceId, cwd (including
descendants), statuses or exact string labels. Query terms also match project
names, branches and provider/model. includeArchived and includeBackground
default to false. The reply contains agents, totalCount and hasMore.
An explicit archived flag on either list retains the older response shape.

`inspect_workspace`, `rename_workspace` and `update_workspace` select a
workspace by ID. You may omit the ID if the companion was launched with
`--workspace-id` or `PILSNER_WORKSPACE_ID`. Provider processes inherit the
workspace ID from the daemon. A shared checkout path never selects a
workspace implicitly. Title and metadata changes commit together; a null
title restores the derived name and a null metadata value removes that key.

`get_agent_status` and `update_agent` take an exact agent ID or unique
prefix. Update accepts a name, string labels and a settings object. Set
modeId, model, thinkingOptionId and features between turns. A null model,
thinking option or feature clears that override. The host checks the
effective launch and commits annotations and settings together. Reserved
labels cannot be edited. An agent-scoped companion inherits PILSNER_AGENT_ID;
it cannot switch its own mode or disable its active planning restriction.
These tools return their fields at the top level on recent clients.

Use `list_providers` and `list_models` to discover enabled catalogs.
`inspect_provider` accepts a provider ID or provider/model, plus optional
draft settings. Choose a registered cwd or use the launch workspace.
Supplying both requires matching directories. Probes never return provider
environment variables or raw stderr. Codex plan_mode and service_tier
must be available for the selected model.

`list_workspace_scripts`, `start_workspace_script` and `stop_workspace_script`
require an explicit workspaceId. Start and stop also require a scriptName.
Only named commands in a trusted workspace can start. Removing trust or
the script definition does not prevent stopping a running script.

The connection speaks newline-delimited JSON-RPC and negotiates an MCP
protocol version on initialize. Incoming messages are limited to 128 KiB,
and oversized input ends the connection. CLI calls have a 10-second deadline
and bounded output. Notifications receive no reply and never invoke the CLI.
