# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| M8.09 Domain | External | Owner / coordinator | Two five-minute Wrangler device codes expired. Request another only when the owner is present. Verify the pilsner.app zone read-only; no DNS or deployment changes yet. |
| M2.18 Schedule edits | Integration | Coordinator | d345b33 passed eight schedule tests and a stdio journey. Verify managed policy and the combined daemon. |
| M2.18 Session close | Integration | Coordinator | 7493b67, 9267110 passed the synthetic lifecycle journey. Check cancellation authority, worker cleanup and combined suite. |
| M2.18 Change-request watches | Integration | Coordinator | 14db4c7 needs compilation, authority review, duplicate suppression, unsubscribe and recovery with a synthetic forge. |
| M4.08 Voice | Active | Coordinator | Connect opted-in speech output to one authorized socket, verify playback acknowledgments, cancellation and disconnection. |
| M4.08 Synthesis | Active | Speech worker | Validate size, format, process exit and cancellation for owner-configured WAV output. |
| M1.12 Private RPC input | Active | CLI worker | Keep sensitive request JSON off the command line and bound reads, writes and deadlines. |
| M4.08 Voice contract | Active | Fixture worker | Verify a synthetic session on two sockets and an agent-scoped MCP caller. |
| M9.10 Community export | Retest | Coordinator | 8c491d6 passed 6,473 checksums and 27 manifests, then failed a fixture deadline. Five worktree tests passed with the corrected fixture. Repeat the independent build and 24 journeys. |
| M2.18 Rust qualification | Active | Coordinator | Check all targets and managed-host policy after integration. Preserve failures separately from passing reruns. |
| M0.08 GitHub administration | External | Owner | Current development uses direct main pushes. Organization migration, GitHub App and PR workflow follow the core build. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- M2.18 `5a84278`: all six managed-host tests and strict Clippy passed. M9.10: all five worktree creation tests and formatting passed; see evidence/worktree-setup-budget-01.log.

- M5.01 `c40cab7`: all five PostgreSQL 16.16 cases passed on the isolated Unix socket with normal runtime limits. Container and volume inventories empty after cleanup.
- M2.18 `8c491d6`: five combined stdio journeys passed: provider profiles, heartbeat creation and deletion, permission decisions, host pairing and ordinary schedules. Live integrations, model-specific usage, host labels and reachability remain open.
- M2.18 `3e95a11`: six isolated journeys passed including agent creation, held prompt replay, rejected steering without interruption, worktree adoption and archive, schedule receipts, activity and workspace metadata.
- M9.10 `e13263e`: all eight private upload tests passed under umask 022; ordinary host permissions checks are unchanged.

- M2.11 `175606e`: five focused ACP probe tests including delayed cooperative exit passed. The pre-integration suite passed 268 Rust tests, formatting and strict Clippy; five PostgreSQL cases run separately.

- M2.18 `8ecc20b`: six MCP journeys and host/service journeys passed together. Includes terminal ownership and keys, activity redaction and mode checks, plus new-agent schedule filtering and receipt replay. The managed-host suite passed six tests.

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
