# Claude Workflow and Agent child history

Chromium used a disposable Claude Code 2.1.312 executable with an offline
Anthropic Messages fixture. Claude Code ran its native Workflow and Agent
tools; the loopback model supplied deterministic results. No account session
or hosted inference was used.

`WEB-72C011D1CCBE`: the Workflow row showed a running indicator while the
model held the child, then completed when released. The parent showed one
Workflow tool card and no Task Notification card. The generic read-only
child pane showed the marker from the native structured journal result
and could reopen it from a fresh browser profile after a daemon restart.

`WEB-0514E8EE9DE9`, direct Claude child portion: the native Agent label,
child prompt, and child reply appeared in the child pane. The reply did not
appear as a parent assistant message. The parent callout returned to the
parent reply, and the child history reopened after restart. The fixture
did not exercise the nested Claude case or the other providers in the
shared specification.

Both children were readable by a password-authenticated observer with
parent history access. Using either child with the other's parent ID
returned an error and no rows. The parent Workflow card uses only a
normalized identity and status; the native script, raw notification and
journal path are excluded. All seven provider-child storage tests passed.

Inside the offline launcher, use the built host and a disposable vendor CLI:

```bash
node apps/workspace/scripts/smoke-real-claude-workflows.mjs "$CARGO_TARGET_DIR/debug/pilsner" "$TEST_CLAUDE" --subagents-only
```

Workstation logs: `claude-subagent-240-build.log`,
`claude-subagent-240-browser-7.log` and `claude-subagent-240-storage.log`.
