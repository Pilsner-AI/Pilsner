# Local cross-workspace child delegation

In the host owner's `config.json`, enable the bundled orchestration tools
and name both workspaces by ID in `trustedWorkspaces`. Grant a specific
parent in its current workspace access to one target workspace:

```json
{
  "tools": { "enabled": true },
  "trustedWorkspaces": ["ws_source", "ws_target"],
  "childDelegations": [
    {
      "parentAgentId": "agt_parent",
      "sourceWorkspaceId": "ws_source",
      "targetWorkspaceId": "ws_target"
    }
  ]
}
```

The parent uses the bundled MCP `create_agent` with an explicit `workspaceId`.
An eligible direct local turn can use the grant for that target. The host records
the parent relationship and, when requested, returns a completion notice. Reload
the host configuration after removing a grant or removing either workspace from
the trusted list. Re-adding a grant does not restore outstanding notices under
its previous authorization.

On Rust 1.100.1, the local CLI and MCP build and strict Clippy passed.
The synthetic Codex journey checked default denial, an untrusted target,
an out-of-scope target, missing or forged proof, real parentage, notice delivery,
credential redaction, removal and re-grant, explicit detach during the child
turn, parent archive detaching an active child, and rejection of an archived
target. The existing MCP creation and local completion journeys also passed.
Logs are in the workstation evidence directory `delegation-220/`.

The journey qualifies direct local execution on one host. It does not exercise
ACP adapters, live providers, paired routes, cross-host creation, browser
behavior, or the narrower races between revocation or archive and a queued
turn being claimed.
