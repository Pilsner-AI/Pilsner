# Segmented chat and timeline browser verification

The isolated Chromium runs used the Rust host and the fresh `timeline-browser-155/cache-web` export. External provider accounts and soak cases were excluded. Raw logs and traces are on the Meshify SSD under `evidence/chat-browser-156`; paths below are relative to that directory.

| Spec | Initial passed / failed / skipped | Verified passing after follow-ups |
| --- | --- | --- |
| agent-scroll-return | 4 / 1 / 0 | 4; embedded question fixture missing |
| agent-stream-ui | 4 / 5 / 0 | 8; segmented Thinking still fails |
| agent-timeline-scroll-smoothness | 7 / 0 / 0 | 7 |
| chat-outline | 14 / 0 / 0 | 14; two directory plugin cases excluded |
| mermaid-streaming | 0 / 1 / 0 | 1 |
| streaming-markdown | 0 / 1 / 0 | 0; unfinished bold test failed; two directory ACP cases excluded |
| viewed-agent-timelines | 5 / 2 / 0 | 6; retained render counting needs a profiling export |
| background-reconnect | 1 / 0 / 0 | 1 |
| turn-collapse | 0 / 9 / 1 | 3; other grouping and orchestration cases remain unresolved |

- `run.log`: initial 44-case suite (34 passed, 10 failed). `group-run.log`: initial 11-case shard (1 passed, 9 failed, 1 skipped).
- `stream-retry.log` and `stream-final.log`: stable Markdown roots, viewport anchoring, tool hit targets, first-turn elapsed timer, and Mermaid streaming.
- `attribution-semantic.log` and `clip-run.log`: desktop and compact sender attribution and preserved clipping while expanding the adjacent tool group.
- `owner-attribution-contract.log`: local owner and launch-scoped attribution, rejection of password-authenticated, unknown, self, and remote senders, native steer, and queued recovery. `attribution-rust.log`: five sender tests passed.
- `second-port.log`: online replacement passed using a distinct loopback listener, real pong latency, and the ordinary adaptive selector. Both chats remained synchronized. Synthetic authentication stayed inside the Node fixture.

The original five timeline specs passed together in `evidence/timeline-browser-155/integrated-run.log`: 39 passed, one directory plugin case skipped. The corresponding `timeline-evidence.md` records each run and per-spec totals.

## Residual rerun

A fresh browser export from the integrated host and the second-port fixture was used for these runs. The browser cases, Rust build, and test output are in `evidence/chat-residual-156` on the Meshify SSD.

| Spec | Initial pass / fail / skip | Final pass / fail / skip |
| --- | --- | --- |
| agent-scroll-return | 4 / 1 / 0 | 5 / 0 / 0 |
| agent-stream-ui | 8 / 1 / 0 | 9 / 0 / 0 |
| streaming-markdown | 0 / 1 / 2 | 1 / 0 / 2 |
| turn-collapse | 4 / 5 / 1 | 7 / 2 / 1 |
| Total | 16 / 8 / 3 | 22 / 2 / 3 |

`run.log` and `final.log` are the full runs. `questions.log` confirms authorized inspection and answer submission over the Codex fixture. `stream-retry.log` confirms the first Thinking paragraph is shown before the second, and incomplete bold and links render correctly before completion and after reload. `group-run.log` passes all four targeted grouping cases; `whole-turn-unit.log` passes six storage cases. Directory plugins remain skipped.

The first run of the delegated child case still used the reference HTTP endpoint. With the scheduler SDK fix, `heartbeat.log` confirmed schedule creation and execution before the Rust host emitted an inline badge.

`triggers-committed.log` passes both remaining cases on the rebuilt Rust host (2 passed in 53.7s). The heartbeat preserves the previous summary and reply and produces its own badge, summary, and timing footer. The provider fixture uses the actual daemon-injected `pilsner-mcp` stdio configuration for the parent and child. It verifies the first compact Child completion while Grandchild is running and the second after Child handles the grandchild's completion, with no sender label or provider envelope in the browser output. Only local synthetic providers were used.

The automation test rejects a forged token, a mismatched request, and a closed reservation. `triggers-automation-schedules.log` confirms all 13 scheduler integration cases, including that the original prompt travels unchanged on stdin and interrupted attempts do not replay.

`triggers-host.log` passes all nine daemon checks, including rejection of a forged scheduler request over the socket and the actual heartbeat's durable turn identity. `triggers-migration-confirmed.log` and `triggers-legacy-host-migration.log` pass all seven storage checks, including upgrades from the old queue layouts and preservation of pending work.
