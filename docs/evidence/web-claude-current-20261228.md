# Current Claude browser qualification

These runs used the current Rust E2E host, Chromium installed under the
Meshify build volume, Claude Code 2.1.312, and the deterministic Anthropic
loopback fixture. The E2E harness now seeds the disposable Claude command with
`bypassPermissions` and `plan` modes when `CLAUDE_TEST_BINARY` is present.

## Task list

`provider-task-list.real.spec.ts --grep "Claude|claude"` ran seven Claude
cases. The native task-list case passed; six background/monitor cases failed.
The background failures include the explicit Rust provider refusal
`Claude interactive permissions with a non-prompting mode` when the suite
requests `bypassPermissions`; the remaining cases then lack `SPAWNED` replies.
This is an intentional safety boundary, and does not qualify the complete
`WEB-31C214469EF0` row.

Focused passing case:

```text
claude shows native task progress above the composer: passed (4.6s)
```

## Permission steering

`permission-steer.real.spec.ts --grep "Claude"` reached the real Claude
fixture, but no `permission-request-question` appeared during the 180-second
window. The `WEB-B5D48DC9BC9F` row remains open; the Codex case is still the
only qualified half of that shared row.

No hosted inference, account session or customer data was used.
