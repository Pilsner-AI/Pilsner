# Chat, sidebar, and notification browser qualification

Chromium against the isolated Rust daemon covered 34 distinct passing cases
across the baseline and targeted reruns. The runs used one worker, no retries,
and no external providers.

| Spec | Passed | Outside Rust qualification |
| --- | ---: | --- |
| `chat-find.spec.ts` | 10 | Find in a plugin-rendered prompt |
| `client-slash-commands.spec.ts` | 7 | Plugin slash command with an attachment |
| `notification-settings.spec.ts` | 1 | Plugin focus suppression, plus the plugin delivery, click routing, and mute step in the mixed case |
| `sidebar-views.spec.ts` | 0 | The sole test requires directory sidebar plugins |
| `turn-collapse.spec.ts` | 9 | Folding work before a plugin-rendered reply |
| `viewed-agent-timelines.spec.ts` | 7 | None |

The five excluded tests and the plugin step need the legacy directory plugin
runtime. Built-in browser notifications exercise finished, approval, and error
turns, persistence across reload, and the global pause switch.

The heartbeat and delegated-child cases verify that Rust chat shows host
turn markers. The connection test uses two real routes to the same Rust host,
checks that it stays online through the handoff, and checks delivery to both
chats. The retained-chat case passed on an export with
`PASEO_WEB_PROFILING=1`, including the comparison of hidden commits and the
draft check after reopening.

Slash commands wait for the host's archive confirmation before changing a tab.
The idle `/clear` case verifies that the replacement keeps the model and mode
and that the original is archived. Two added cases verify that `/clear` keeps
an active turn or a paused queue in the original chat.

Artifacts are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:

- `chat-sidebar-baseline.json`: Find and seven built-in turn-collapse passes.
- `chat-sidebar-timeline-slash.json`: Five viewed-timeline passes.
- `chat-turn-markers.json`: Both recovered turn-collapse cases.
- `chat-sidebar-online-v4.json` and `chat-sidebar-retained-profile.json`:
  The recovered online handoff and retained-chat cases.
- `chat-sidebar-final-focused.json` and `chat-slash-paused.json`: All seven
  built-in slash cases and the built-in notification case.

The Rust workspace build, strict provider and daemon library Clippy, and app
type checking also passed.
