---
name: pilsner
description: Coordinate coding agents through a Pilsner host when the user wants work delegated, monitored or resumed in Pilsner.
---

Use the Pilsner MCP companion for the current host. Preserve the launch
workspace and agent identity. Resolve the workspace with `list_workspaces`
and inspect existing agents before creating another one. The same checkout
can belong to multiple workspaces; use IDs, not a path or title, for writes.

For new work, use `list_providers` and `list_models` to select an available
pair within the user's constraints. Give `create_agent` a short title,
initial prompt, owned files, acceptance check and a distinct idempotency key.
Keep concurrent edits disjoint. A child created by an agent is scoped to
the current workspace. Do not claim isolation unless a separate worktree
was actually created.

After a lost reply, retry the same operation with the same arguments and
key. If the host reports an unknown outcome, inspect the agent and queue
instead of submitting fresh work. A completion notice reports the outcome,
not the answer. Inspect the result and changes before integrating them.
