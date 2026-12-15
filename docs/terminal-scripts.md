# Workspace scripts in the terminal worker

The terminal worker owns script processes, their PTYs, and the latest run for
each workspace ID and script name. The daemon authorizes these requests and
chooses the command, directory, and optional port before calling the worker.
The port records an assignment; the worker does not bind or proxy it.

`TerminalClient::start_script` returns a `ScriptInfo` with the PTY terminal ID.
Use the ordinary terminal replay and observe calls for its output. The worker
rejects a second start for the same workspace and name while its child is
running. Two workspaces can run the same script name independently.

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
