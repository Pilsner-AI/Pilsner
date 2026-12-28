# Current Claude browser qualification

These runs used `main` at `6d49fb9c`, the current Rust E2E host, Chromium
installed under the Meshify build volume, Claude Code 2.1.312, and the
deterministic Anthropic loopback fixture. The disposable host must have both
`pilsner-terminal-worker` and `pilsner-automation` beside the E2E CLI; omitting
those companions leaves the browser on `Loading agent history` and returns
`terminal worker I/O: No such file or directory`.

## Task list

Focused current-source run:

```text
provider-task-list.real.spec.ts --grep "claude shows native task progress above the composer"
passed (4.9s), with the companion binaries present
```

The broader six background/monitor cases still exercise the intentional Rust
refusal `Claude interactive permissions with a non-prompting mode` when they
request `bypassPermissions`; those cases cannot qualify the complete
`WEB-31C214469EF0` row.

## Permission steering

`permission-steer.real.spec.ts --grep "claude keeps the rejected plan"` reached
the fixture after the companion binaries were built. The pending plan appeared,
the follow-up completed with `CLAUDE_STEER_RECEIVED`, but the rejected plan was
not retained as a `timeline-plan-card`; the conversation-order assertion timed
out after 180 seconds. The dedicated
`plan-approval.claude.real.spec.ts` then failed before the permission prompt
because its temporary workspace was reported unavailable after launch. These
are separate fixture/harness limitations; no product change is verified.

The `WEB-B5D48DC9BC9F` row remains open. The Codex case is still the only
qualified half of that shared row.

Artifacts for this run are under
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-claude-blockers/`:
`permission-with-worker.log`, `task-list-with-worker.log`, `plan-approval.log`,
and the Playwright traces and screenshots in the worktree `test-results`
directory.

No hosted inference, account session or customer data was used.
