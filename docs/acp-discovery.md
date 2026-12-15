# Custom ACP model and mode discovery

Set `probe: true` on a custom ACP profile to permit executable discovery. The
catalog uses the configured command, `args`, `probe_args`, effective `PATH`,
profile environment, and requested workspace directory. A probe sets
`NO_BROWSER=true`, initializes ACP v1, and opens an empty discovery session
without sending a prompt or attaching MCP servers. It declines server requests
and closes the temporary session when supported.

The catalog recognizes native legacy model and mode lists, grouped selectors,
the `thought_level` selector, and model-specific reasoning choices. The
refresh shares one deadline across all phases, including cleanup. Per-scope
results are cached in memory, and executable replacement bypasses the cache
age. A failed attempt reports the error alongside the last successful result
in that scope. It never probes an unselected or opted-out profile.

The graphical catalog warms enabled profiles with `probe: true` on the first
authorized read. Requests in the same scope reuse the cached catalog. The CLI
list operation remains read-only; use provider refresh for explicit discovery.
An agent's available modes come from its own workspace cache and profile.

The daemon uses `Catalog::refresh_selected`. `Catalog::launch`
uses an explicit static mode mapping when it exists; otherwise it asks the
ACP session to select the requested mode. A caller can also set
`LaunchRequest::thinking_option_id` before starting the provider. The adapter selects
model, mode, then thinking, using updated session capabilities after each
acknowledgment. It refuses unsupported choices and stops before sending the
prompt when the session rejects or fails to confirm a selection. Explicitly
configured model aliases remain usable with agents that omit them from their
native inventory. The probe does not install agents or authenticate accounts.
