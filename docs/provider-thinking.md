# Provider thinking preferences

Set `--thinking high` on `pilsner run` or supply `config.thinkingOptionId`
when creating an agent. The host persists the selection with the model and
mode. A graphical settings change applies on the next launch. The host rejects
changes while a turn, queue or unresolved rewind still owns the current launch.
Dynamic choices must also be confirmed by the provider before the next prompt.

The host passes a requested thinking level as `LaunchRequest.thinking_option_id`.
Omitting it keeps provider defaults. Codex, Claude, and OpenCode also accept
the explicit `default` choice without sending an override.

Codex sends supported `effort` values on `turn/start`. Claude passes its
verified effort levels via `--effort`; the Off and Ultracode controls in the
pinned SDK have no equivalent in this adapter. Pi and Oh My Pi use
`set_thinking_level` and confirm the level through `get_state` before sending
the prompt. ACP applies a session-advertised `thought_level` choice and waits
for confirmation. OpenCode's pinned integration sets a variant through the
API, which this CLI adapter does not use; it rejects non-default variants.

Unrecognized or unsupported explicit preferences fail. If Pi or Oh My Pi
returns a different level, the adapter refuses to send the prompt. Fixtures
exercise the native requests and CLI arguments without real provider accounts.
