# Scoped chat tools for ordinary Hub triggers

Reference: the pinned Paseo 0.21.3 public documentation, under
`public-docs/hub/tools.md`. All provider requests in this exercise use
loopback HTTP endpoints with synthetic tokens and content.

- `replies::tests::sqlite_trigger_chat_tool_grants` exercises a webhook
  execution through Hub's authenticated MCP router. It verifies the worker
  opt-in, action discovery, wrong execution/action/channel/connection
  rejection, exact Discord message and thread parent checks, recent Discord
  messages, Slack and Discord delivery, contextual Discord thread creation,
  stable receipts, changed retry rejection, an ambiguous provider response,
  an abandoned send, and continuation grant changes.
- `connector_launches_scoped_chat_tools_for_manual_trigger` starts the
  connector binary, a local Hub router and a Slack fixture. The fake daemon
  CLI uses the capability supplied by the connector, finishes the execution,
  and verifies that the outbound worker delivers its exact queued message
  once after the connector exits.
- `form_edits_grants_and_preserves_yaml_references` checks form
  round-tripping and routes drafts with YAML references back to YAML view.
  The schema 27 migration tests cover older trigger revisions, project
  sequences and the backup version assertions.

The same provider journey is available as
`replies::tests::postgres_trigger_chat_tool_grants` for the isolated
PostgreSQL harness. This worktree did not start or connect to that engine.
The fixtures do not qualify real Slack or Discord accounts or credentials.
