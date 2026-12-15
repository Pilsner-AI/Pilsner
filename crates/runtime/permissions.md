# Runtime permissions

`AgentRuntime::spawn_with_permissions(template, listener)` and
`AgentRuntime::spawn_durable_with_permissions(template, event_sink, listener)`
add a provider permission listener without changing the normal runtime
event stream. Drain both channels. `pilsner_runtime` re-exports the
provider permission types.

Use `runtime.resolve_permission(id, choice).await` after verifying that the
caller may control this agent and that the choice is one the current
request offers. Store request IDs only as pending state. A resolution,
turn stop, provider exit or host restart invalidates the request. Do not
restore or replay pending permission decisions. See
[provider permissions](../providers/permissions.md) for the native mappings
and failure semantics.
