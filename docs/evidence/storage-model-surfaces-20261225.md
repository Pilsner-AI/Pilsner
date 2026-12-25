# Storage model surface qualification (2026-12-25)

These rows are backed by deterministic Rust and protocol fixtures on the
SSD-backed checkout. They cover the serialized schedule discriminated unions
and the Git process-limit boundary; they do not claim native filesystem
qualification on every supported operating system.

Evidence sources:

```text
crates/automation/tests/schedules.rs
apps/workspace/packages/protocol/src/schedule/types.test.ts
tests/schedule_cli_journey.py
tests/mcp_schedules_journey.py
crates/workspaces/src/command.rs
crates/workspaces/tests/*.rs
```

The schedule tests cover cron, interval, timezone, target identity, worktree
retention, restart and replay. Workspace tests cover bounded Git subprocess
arguments, timeouts, protected roots and refusal before mutation.

The agent persistence and runtime metadata shapes are also exercised by the
resume and agent-list journeys, including codec round trips, native handle
retention and sanitized runtime model fields.
