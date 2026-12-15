# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| M8.09 Domain | External | Owner / coordinator | Two five-minute Wrangler device codes expired. Request another only when the owner is present. Verify the pilsner.app zone read-only; no DNS or deployment changes yet. |
| M2.18 Terminals | Integration | Coordinator | 8ecc20b: scope, raw keys, capture, worker restart and managed access in the combined build. |
| M2.18 Schedules | Integration | Coordinator | f4cdb99: reject heartbeat targets and retain relative-expiry receipts over restart. |
| M2.18 Activity and mode | Integration | Coordinator | 24095fb: check bounded activity summaries, retirement, error redaction and self-mode limits. |
| M9.10 Community export | Next | Coordinator | Rebuild from a fresh allowlist with the six MCP journeys, primary CLI workflows and final checksums. |
| M0.08 GitHub administration | External | Owner | Current development uses direct main pushes. Organization migration, GitHub App and PR workflow follow the core build. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- M2.18 Agent discovery: exact counts, attention order, ranked search, disabled providers, workspace boundaries, private tab labels and legacy listing. See tests/mcp_workspace_journey.py and the storage automation_directory tests.

- M2.18 `7896518` (pushed): 257 Community tests and six managed-host tests passed, including policy denial of a resolved model alias and atomic rollback with concurrent label edits.

- M9.10 `582f321`: standalone export 13, 27 local manifests, 255 Rust tests, 13 CLI journeys and 6,432 checksums. Five PostgreSQL tests need a separate database.
- M2.18 `d26df22`: provider summaries, selected model probes, draft controls and failure redaction. Script tools verified trust, restart, isolated workspaces, removed definitions and exit reporting.

- `5069cc3`: workspace labels, pins, agent metadata, replay and browser restart.
- `cf2386b`: project name overrides, migration and two-browser synchronization.
- M5.07 `38d8bd5`: deterministic reply retry boundaries at 1,999 and 2,000 ms.
- M3.04 `5907a11`: pinned directory cursors, Chromium offline reconciliation, 247 workspace tests and strict Clippy.
- M0.03 `39e162a`: checkout relocated beside the other projects, all 26 linked worktree HEADs retained. Storage audit and push with relocated identity passed.
- M8.09 `f04e7f6`: six service routes, four public pages, desktop and mobile demo checks, Cloudflare dry run and local archive verified. See commercial/site/README.md.
- M2.03 `0e9a147`: terminal registration loss, idle retirement, ownership replacement, live PTY and host restart verified on Linux.
- M2.18 `2c7d309`: local workspace discovery, inspection, atomic edits and agent status/name/label tools passed the two-restart journey. Provider handoff checked the exact workspace, agent and host.
