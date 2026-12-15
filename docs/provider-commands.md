# Provider slash commands

The catalog discovers slash commands on demand for a single provider profile in
the requested working directory. Only enabled profiles with `probe = true` can
start a discovery process. This uses the profile's configured executable,
arguments, and environment. Claude and OpenCode return an empty inventory because
these profiles do not have a native command probe.

| Adapter | Native discovery |
| --- | --- |
| Codex | Initialize app-server and call `skills/list` for the working directory. Only enabled skills are returned. |
| ACP | Initialize protocol v1, open an empty session, and read the latest advertised command inventory for that session. Close the session if the provider advertises support. |
| Pi | Ask the JSONL RPC process for `get_commands`. |
| Oh My Pi | Ask the JSONL RPC process for `get_available_commands`, with skills enabled. |

Discovery sends no user prompt, never loads an existing session, and rejects
provider requests to run client methods. Provider output and run time are
bounded. Results are cached separately from model inventories, by provider,
working directory, launch environment, and executable identity. Successful
results are reused for the configured freshness window (at least one second);
failed probes wait five seconds before retrying.
