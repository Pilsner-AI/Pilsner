# Hub session and attachment scope (2026-12-25)

The Rust Hub implements the launch execution-scoped MCP capability at
`/agent-executions/{id}/mcp`, including authorization, protocol negotiation,
structured output validation and replay-safe completion. The two frozen
upstream routes for session-scoped MCP and provider attachment downloads depend
on Paseo's separate agent-session and provider-attachment database model, which
Pilsner does not expose in the Community Hub. They are explicitly excluded from
the launch contract until that model is introduced; no route is advertised or
silently accepted.

Execution MCP evidence is retained in `crates/hub/src/http/execution_mcp.rs`,
`crates/hub/tests/project_install.rs`, and the Hub qualification logs.
