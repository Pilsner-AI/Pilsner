# Pilsner MCP

Configure an MCP client to run `pilsner-mcp --home PATH` over standard I/O.
If the Pilsner CLI is outside PATH, pass `--cli FULL_PATH` or set
`PILSNER_CLI`. Start the local Pilsner daemon with the same home first.

The server advertises tools for host status, provider and workspace discovery,
supervised scripts, agent inspection and timelines, and starting, prompting
or stopping agents.
Those tools use the same local credentials and host operations as the Pilsner
CLI. The selected home is fixed for the session. The companion exposes only
named actions. Terminal input can execute commands with the host user's
privileges; grant access to the companion accordingly.

The launch workspace and agent narrow what scoped tools can do. Set them
when starting the companion, outside the tool arguments. They do not
isolate a process that can independently read the daemon's owner credential.

Use `create_workspace` with isolation `local` to adopt an existing directory
or `worktree` to branch from a registered checkout. Worktrees use local or
cached branches. Setup scripts and remote change-request checkout are not
part of this call. `archive_workspace` requires an idle workspace and keeps
the checkout, including local changes. It also archives the workspace's
active records; restoration leaves previously archived agents alone.

`create_agent` takes a short title, a provider/model pair and an initialPrompt.
If launched by an agent, it creates a child in the same workspace and
preserves the caller's mode restrictions. From a standalone companion,
select a workspaceId or use the current directory. Settings may include
modeId, thinkingOptionId and supported features. System prompts and
completion callbacks are not available.

`send_agent_prompt` defaults to steering from an agent and interruption
from a standalone companion. Set activeTurnBehavior explicitly to `queue`,
`steer` or `interrupt`. If a provider declines steering, the message waits
in the queue. An unknown outcome is held for review. `cancel_agent` stops
the current turn and holds pending work. `archive_agent` also retains
history and pending messages when moving the agent to the archive.

Supply an optional idempotencyKey to `create_workspace`, `archive_workspace`,
`create_agent`, `send_agent_prompt`, `create_schedule` or `run_schedule_once`.
After a lost reply, repeat the same arguments and launch context with the
same key. A keyed prompt retry returns the original message ID and does
not start a second turn. Use a new key for a new operation. Without a key,
calls are independent.

Use `list_workspaces` to search by query, project ID or directory. It
returns up to 20 active results by default (maximum 100), plus totalCount
and hasMore. Pass includeBackground to include background workspaces.
Use `list_agents` for compact summaries. Filter by workspaceId, cwd (including
descendants), statuses or exact string labels. Query terms also match project
names, branches and provider/model. includeArchived and includeBackground
default to false. The reply contains agents, totalCount and hasMore.
An explicit archived flag on either list retains the older response shape.

`list_hosts` reads the local daemon ID and registered destinations without
opening connections. Unknown labels and reachability are null. Pairing
secrets, device keys and relay addresses are not returned.

`list_pending_permissions` shows currently available one-use decisions.
An agent can review descendants in its launch workspace; it cannot grant
itself permission. A standalone companion can review requests within its
configured workspace, or across the host without a binding. Use the
returned agentId and request ID with `respond_to_permission`. Responses
must choose an offered action. Provider command text and raw inputs are
omitted. Review the full action in the trusted interface before approving.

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

`get_agent_activity` summarizes active timeline entries, including edit and
shell categories without their arguments or results. A limit selects recent
activity. Opaque native events and retired entries are omitted. The current
limits are 100,000 updates, 8 MiB of selected input and 64 KiB of output.
`set_agent_mode` applies the same between-turn policy checks as `update_agent`.

Use `list_providers` and `list_models` to discover enabled catalogs.
`list_profiles` returns the named launch settings in config.json's
`agentProfiles` array, in configuration order. For example:

```json
{"agentProfiles":[{"id":"review","name":"Code review","provider":"codex",
  "model":"my-model","options":{"plan_mode":true},"notes":"Review changes"}]}
```

Profiles are shown to the local companion, including any notes and
systemPrompt. They must not contain credentials. The daemon accepts the
older featureValues spelling for options. Only supported provider options
are allowed. The profile list does not launch or probe executables.
When usage is authorized, matching host accounts appear once in usage,
linked by usageReportIds. The usage source's provider field overrides
its source ID for matching. Agent-specific accounts are excluded.
Listing never forces a manual refresh. Usage failures do not hide profiles.

`inspect_provider` accepts a provider ID or provider/model, plus optional
draft settings. Choose a registered cwd or use the launch workspace.
Supplying both requires matching directories. Probes never return provider
environment variables or raw stderr. Codex plan_mode and service_tier
must be available for the selected model.

`list_workspace_scripts`, `start_workspace_script` and `stop_workspace_script`
require an explicit workspaceId. Start and stop also require a scriptName.
Only named commands in a trusted workspace can start. Removing trust or
the script definition does not prevent stopping a running script.

Use `list_terminals`, `create_terminal`, `capture_terminal`, `send_terminal_keys`
and `kill_terminal` with a local session. A launch workspace restricts the
visible terminals, including when listing all directories. Terminal names
and workspace bindings survive daemon restarts in the live PTY worker.
Capture uses inclusive line indices, with negative indices relative to the
end. To enter text that would otherwise be treated as a key, set literal
to true. New worker operations require a matching Pilsner terminal worker.

`list_schedules`, `inspect_schedule` and `schedule_logs` show schedules that
start new agents. Heartbeats belong to existing agents and are separate.
An agent with its registered workspace can use `create_heartbeat` with
prompt, cron and optional timezone, name, maxRuns, expiresIn and
idempotencyKey. Repeating a name refreshes the same unfinished heartbeat.
A keyed retry does not extend the expiry or revive a deleted job.
`delete_heartbeat` accepts only an ID belonging to the caller.
`create_schedule` currently requires a registered local workspace and
archiveOnFinish set to false. Set an optional maxRuns or expiresIn (for
example, 2h30m). Use `run_schedule_once` without shifting the next cron
deadline. Use `pause_schedule` before `update_schedule` or `delete_schedule`.
Updates support name, prompt and cron with timezone. Use `resume_schedule`
to restart automatic dispatch.

The connection speaks newline-delimited JSON-RPC and negotiates an MCP
protocol version on initialize. Incoming messages are limited to 128 KiB,
and oversized input ends the connection. CLI calls have a 10-second deadline
and bounded output. Notifications receive no reply and never invoke the CLI.
