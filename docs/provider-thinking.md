# Provider thinking preferences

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
