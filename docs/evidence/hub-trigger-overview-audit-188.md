# Trigger overview scope audit

The trigger overview in the pinned `public-docs/hub/triggers/index.md`
is broader than worktree creation. Pilsner supports YAML in the dashboard
and deployment from `.paseo/triggers`. It checks connected worker choices
for new or changed targeting, preserves offline prompt-only edits, validates
all named branches, and checks explicit grants for a mapped daemon and path.
See the [named target](hub-trigger-named-target-188.md) and [native
options](hub-trigger-native-options-188.md) evidence. All three scoped
[worktree directives](hub-trigger-worktree-188.md) pass with the real
connector.

The [continuation](hub-trigger-continuation-20261226.md) fixtures cover
native conversation IDs, explicit keys, archive restore and isolation.
[Mapped steering](hub-trigger-mapped-steering-188.md) verifies one live
Codex turn. [Implicit replies](hub-trigger-implicit-replies-188.md),
[explicit reply limits](hub-trigger-replies-20261227.md), and
[authenticated agent links](hub-trigger-session-link-188.md) cover
verified delivery destinations, limits, failure on missing required
destinations, and how signed-in users reach the recorded agent.

Remaining differences and limits:

- The dashboard offers a [single-event Form](hub-trigger-form-188.md), YAML,
  audience defaults and a structured daemon/path editor. Advanced settings,
  multi-event triggers and named agent choices stay in YAML.
- Hub launch choices come from locally supported providers. Native option
  qualification is for Codex; plugin providers and unconditional Hub MCP
  preapproval across every upstream provider were not established. Implicit
  replies require a connector opt-in for providers configured for that MCP
  transport.
- Live busy steering is qualified for Codex. Other providers can continue
  from idle; an equivalent busy-turn path is not qualified. Worktree runs
  use an explicit new-agent continuation.
- The arbitrary channel read/post Integration tools mentioned at the end
  of the overview are distinct from the reply tools. This audit found no
  matching channel tools in the trigger MCP handler. The build did not
  use external provider or forge accounts, nor drive the operating system
  protocol association for the already-qualified agent link.

Signed synthetic admission and event filters have coverage in the
[trigger qualification](hub-trigger-qualification-20261225.md) evidence.
The worktree suite adds signed wrong-actor and wrong-repository rejection,
duplicate delivery, and claim refusal when the directory grant changes.
