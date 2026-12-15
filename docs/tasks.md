# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| M8.09 Domain | External | Owner / coordinator | Two five-minute Wrangler device codes expired. Request another only when the owner is present. Verify the pilsner.app zone read-only; no DNS or deployment changes yet. |
| M2.18 Schedule edits | Retest | Coordinator | Eight schedule tests and both daemon policy tests passed. Rerun the integrated journey after the first setup subprocess exceeded 30 s on the loaded volume. |
| M2.18 Session close | Retest | Coordinator | The worker journey passed. Repeat the integrated journey after a post-restart command exceeded the ordinary 10 s MCP deadline. |
| M2.18 Change-request watches | Integration | Coordinator | Synthetic forge journey passed at 4a711cd; routed to offline CI at 2146529. Verify managed policy, large activity windows and vendor behavior separately. |
| M4.08 Voice | Integration | Coordinator | Local speech, private RPC and a two-socket fixture are on local/voice-output. Run the integrated build, acknowledgments, cancellation and reconnect checks. |
| M6.02 Enterprise database | Active | Coordinator | Make schema creation and legacy cursor migration atomic. Check a failed migration, retry and normal upgrade without weakening FULL sync. |
| M9.10 Community export | Retest | Coordinator | b1b8352 stopped in the heartbeat policy fixture with an ambiguous timeout. Test 770f800 readiness and shutdown diagnostics before rerunning the independent build. |
| M2.03 Terminal registration | Retest | Coordinator | Five worker registrations missed normal readiness deadlines at 4a711cd. Test atomic, private process records under load and rerun related host and CLI journeys. |
| M2.18 Rust qualification | Active | Coordinator | 4a711cd built and passed strict Clippy. Only the worker target failed. Verify the updated daemon fixtures and registration path. |
| M0.08 GitHub administration | External | Owner | Current development uses direct main pushes. Organization migration, GitHub App and PR workflow follow the core build. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- M0.03 `33ef019`: all 20 development storage checks passed in main and the voice tree. The worker rejected a forged main target directory. Root storage remained read-only.

- M1.12 `67c5230`: 28 CLI, client and automation tests passed including bounded stdin, child timeouts and error redaction.
- M4.08 `38bcee7`: six Rust synthesis checks and a local eSpeak NG sample passed. No audio hardware involved.
- M2.18 `2146529`: six managed-host tests and strict Clippy passed. The forge journey verified launch context, untrusted comment filtering, stale results, restart, deduplication and unsubscribe.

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
