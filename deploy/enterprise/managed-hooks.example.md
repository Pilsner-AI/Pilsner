The official managed host can require installed, signed hooks for a repository.
Add these fields to its operator-owned deployment file:

```json
{
  "repository": "example-repository",
  "hook_keys": {"hook-signer": "REPLACE_WITH_32_BYTE_ED25519_PUBLIC_KEY_HEX"},
  "required_hooks": {
    "before_agent_turn": [{"hook_id": "turn-check", "revision": 3}],
    "workspace_setup": [{"hook_id": "setup-check", "revision": 2}],
    "worktree_setup": [{"hook_id": "worktree-check", "revision": 4}]
  }
}
```

An optional `expires_at` value is a UTC Unix timestamp at which that pinned
requirement stops authorizing operations. It cannot extend the lifetime of the
current signed policy lease. Hooks are disabled when these optional deployment
fields are omitted. Each configured hook is required; missing revisions,
failed verification, blocked outcomes and traps all deny the operation.

Install hooks through the management service with its own hook verification
keys, administrator authorization and a one-use `hook_install` approval.
For each dispatch, the managed host revalidates the installed signature, digest,
event and pinned revision using its own hook keys. The current signed policy
must permit both the operation and the exact `hook_execute` resource,
`repo/<repository>/hook/<hook_id>/<module_sha256>`. The module receives only
the event code and has no host imports. Workspace setup means script execution
and service start; worktree setup covers creation and copying included files.

An approval for a provider callback must use action `permission_grant` and
resource `repo/<repository>/permission_grant/<agent_id>/<request_uuid>`, or
`machine/<machine>/permission_grant/<agent_id>/<request_uuid>` without a
repository binding. Use the canonical dashed UUID. Denial and cancellation use
the corresponding `tool_result` resource and never consume a grant approval.
