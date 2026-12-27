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
its previous authorization. If a delegated prompt or notice is held, the owner
can discard it and submit a new prompt. Editing or promoting the held entry
does not create a new authorization.

On Rust 1.100.1, the local CLI and MCP build and strict Clippy passed.
The synthetic Codex journey checked default denial, an untrusted target,
an out-of-scope target, missing or forged proof, real parentage, notice delivery,
credential redaction, removal and re-grant, explicit detach during the child
turn, parent archive detaching an active child, and rejection of an archived
target. The existing MCP creation and local completion journeys also passed.
The follow-up journey holds the parent while a completion notice enters its
queue. Revoking and re-adding the grant or archiving the child's workspace then
prevents the notice from running. Restart preserves the held entry but does not
make it editable or runnable. Replaying the child's creation receipt returns
the existing child without rerunning it or duplicating the notice.

The fixture also checks that an old launch proof cannot be used after the
parent turn ends, the provider exits, the caller changes, or the administrator
disables and re-enables the issuer. The token is absent from the provider
process environment, other MCP servers, and attributed or completion turns.
The storage test verifies that the delegated initial prompt stays held after
recovery and can only be discarded. The storage host suite passed 29 of 30
tests on the worker base; its unrelated schema 21 upgrade fixture has since
been corrected on the integration branch in `fd908a45`.
Logs are in the workstation evidence directory `delegation-220/`.

The journey qualifies direct local execution on one host. It does not exercise
ACP adapters, live providers, paired routes, cross-host creation, or browser
behavior.
