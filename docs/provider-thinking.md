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
for confirmation.

OpenCode discovers variants with `models --verbose`. When verbose inventory
is unavailable, the catalog can still show plain model IDs. An explicit
variant requires a selected model such as `vendor/model` or a configured
default model. The adapter checks the variant against that model in the
launch directory before passing `--variant` to a new or resumed turn.
An unavailable or wrong-model selection fails without sending the prompt.
Choose `default` or clear the setting to omit the override.

Unrecognized or unsupported explicit preferences fail. If Pi or Oh My Pi
returns a different level, the adapter refuses to send the prompt. Fixtures
exercise the native requests and CLI arguments without real provider accounts.
