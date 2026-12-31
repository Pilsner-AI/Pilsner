# Workspace terminals and scripts

## In the workspace

Choose **Terminal** in a new workspace, or open **New tab** and choose
**New terminal** alongside a conversation. Check the workspace and branch
before running a command. The process runs on the selected host. Switch
back to **Diff** to inspect files changed by a command.

Use **Workspace scripts** for named tasks defined in
[project settings](workspace-config.md). Open the script's terminal to
follow its output. Closing a terminal can stop a running process; switch
tabs instead if you want to come back to it.

## From the CLI

Use `pilsner terminal ls` in a registered directory, or give it
`--workspace ID` or `--cwd PATH`. Use `--all` for all visible terminals.
If two workspaces share a checkout, specify the workspace on creation.

```sh
pilsner terminal create --workspace WORKSPACE_ID --name build
pilsner terminal send-keys build 'cargo check' Enter
pilsner terminal capture build --scrollback
pilsner terminal kill build
```

Commands accept an exact terminal ID, unique prefix or unambiguous name.
`send-keys --literal` writes tokens without interpreting special keys.
Capture accepts `--start`, `--end` and `--ansi`. The legacy `list`, `input`,
`resize` and `close` paths remain available to unscoped scripts using raw
worker IDs. Legacy creation accepts `--program` and `--command`. Bound
terminal lookups never infer ownership just because directories match.

## Workspace scripts

From a registered directory, use `pilsner script ls`, `pilsner script start web`
and `pilsner script stop web`. Use `--json` for the script rows or `--cwd PATH`
to select another directory. If multiple workspaces share a directory,
pass `--workspace ID`. An explicit workspace takes priority over the path.
Remote commands require either the workspace ID or the host path. The host
must trust the selected workspace before a script can start. Listing does
not grant trust or start anything.

The terminal worker owns script processes, their PTYs, and the latest run for
each workspace ID and script name. The daemon authorizes these requests and
chooses the command, directory, and optional port before calling the worker.
The port records an assignment; the worker does not bind or proxy it.

`TerminalClient::start_script` returns a `ScriptInfo` with the PTY terminal ID.
Use the ordinary terminal replay and observe calls for its output. The worker
rejects a second start for the same workspace and name while its child is
running. Two workspaces can run the same script name independently.

Use `pilsner script wait NAME TERMINAL_ID --workspace WORKSPACE_ID` after a
start, or pass `--timeout-ms 0` for an immediate snapshot. `--json` includes
the exact workspace, script and terminal IDs with a structured result.
The worker reports `exited` with an exit code or `signaled` with the native
signal name. A live snapshot reports `pending`; a positive wait of at most
5,000 ms reports `timeout` if the child is still running. Neither result
stops it. Use `pilsner terminal capture TERMINAL_ID --workspace WORKSPACE_ID`
to inspect retained output separately. Both operations check workspace and
terminal read access.

The daemon advertises `workspaceScriptWait`. The native session exchange
is `workspace.script.wait.request` / `workspace.script.wait.response`;
the structured RPC is `script.wait`. The wait accepts `workspaceId`,
`scriptName`, the exact `terminalId`, and optional `timeoutMs` (default 0).
The terminal ID is never resolved by prefix or replaced with the latest
run. `unavailable` distinguishes `notFound` (including a closed or replaced
run), `waitFailed`, `workerUnavailable`, and `olderWorker`. Wait never
starts a worker or a script. A caller can reconnect and submit another
wait for the same terminal on a surviving worker.

On workers supporting exact results, keyed starts retain the original
terminal ID for ten minutes (up to 512 unexpired receipts per worker).
Replay with the same workspace, script and operation key cannot launch
another process within that window, even if the original run has exited.
The receipts live in the worker and do not survive its loss. An older
worker keeps the previous start behavior.

`list_scripts` reconciles running and finished runs after daemon reconnect.
`stop_script` stops the child and retains its PTY replay and exit status.
The next run with the same name replaces that entry; explicitly closing the
PTY removes it. Script entries share the worker's terminal quota. Records and
history survive the daemon process, but are lost if the terminal worker exits.

The v1 worker handshake advertises script support as an optional capability.
A client attached to an older worker can still use ordinary terminals; script
operations return `TerminalError::ScriptUnavailable` without replacing it.

`script_inventory` returns the same bounded records grouped by registered
workspace ID in one request. The daemon can reconcile them after reconnect
without enumerating workspace directories. The daemon still controls which
workspace IDs a client can see. An older worker may support `list_scripts`
without supporting grouped inventory; that call returns `ScriptUnavailable`.

The Rust daemon reads one inventory on startup, then polls every three
seconds while scripts run. Starting or stopping a script wakes the monitor.
For running services only, it checks the worker-assigned loopback port after
a five-second startup period. Pending and stopped services have null health.
One successful TCP connection marks a service healthy; two consecutive
failures mark it unhealthy. Health measures whether a listener accepts a
connection, not the contents of an application response. Each check has a
500 ms budget, with at most 16 active checks per host. A new terminal ID
starts over, even if it uses the previous port.

Use `pilsner exec WORKSPACE script.list` to inspect status. Native actions
`script.start` and `script.stop` take `workspaceId` and `scriptName`.
Starts require a trusted workspace and applicable execution permissions.
Clients subscribed to `script_status_update` receive lifecycle and health
changes. Restarting the daemon reconnects to a surviving worker without
launching a second copy of the service.
