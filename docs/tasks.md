# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| M4.01 Scheduled worktrees | Active | Coordinator | Dispatch to a separate Git checkout, prove replay and retention, reject unauthorized targets and preserve the caller's checkout. |
| M0.08, M0.10 GitHub Actions | Active | Coordinator | Verify the Docker volume fixes, browser check and refreshed dependency snapshot on the transferred repository. |
| M4.01 Schedule specification | Active | scheduled_git_spec | Preserve old dispatches and receipts, add CLI options and reviewed Git-backed imports. |
| M4.01 Scheduled Git storage | Active | scheduled_git_store | Reserve a durable workspace and atomically publish run ownership. Check collision, replay and interruption. |
| M4.01 Schedule cadence | Active | schedule_intervals | Compare MCP intervals and cron edits with pinned server behavior and test timezone preservation. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- M0.02, M0.08, M0.09: the private Pilsner-AI app pushed `9846279` and read back the same SHA. The original labeled runner is online, Actions and Dependabot alerts are enabled and automatic security fixes are enabled and unpaused. The workstation requests tokens for Pilsner-Private only. See [workstation](workstation.md).
- M4.01 `255b7a3`: three storage and three upgrade tests, two daemon schedule checks, the denied-archive regression and both MCP journeys passed. Workspace formatting, strict Clippy and parity validation passed. See evidence/schedule-archive-verify-03.log, evidence/schedule-authority-01.log and evidence/schedule-archive-journey-03.log.
- M9.10 `deda5a7`: standalone export passed 317 Rust tests, all 29 offline journeys and exact post-run checksums for 6,502 files. All 27 manifests were internal. Private engine stopped after container and volume cleanup. See evidence/export-ci-deda5a7.log.
- M2.02, M2.12, M2.18, M5.07 `fd4c312`: 321 Rust tests, six managed-host tests and both strict Clippy checks passed, including the Hub timeout fix. Five database-backed tests run separately. Pushed through b962bd0. See evidence/wire-mode-integrated-01.log and evidence/managed-worktree-mode-01.log.

- M2.12 `fd4c312`: the pinned send-message client rejected an unknown mode, applied a valid mode and replayed the request without another prompt. See evidence/wire-mode-integrated-01.log.
- M5.07 `218fdc1`: an identical retry after a lost status acknowledgment kept one execution attempt. Stale leases remained invalid. See evidence/hub-retry-01.log.
- M2.02 `4b0a301`, M2.12 `9cc16e3`: five authorization tests and four synthetic MCP journeys passed. See evidence/mode-and-change-01.log.

- M4.14 `ed80cbf`: the recovery fixture now owns the daemon through both shutdowns. The full archive, restore, held queue and cleanup passed. Worktree creation has its own test deadline consistent with Git. See evidence/restore-owned-daemon-02.log.

- M4.04 `7a41d7f`: seven host-link tests, directory policy revocation, label changes, re-pair, 60-second expiry, connection failure, relay pairing and scope tests passed. See evidence/partial-and-hosts-01.log.
- M4.08 `a161f1c`: 16 dictation tests, voice authorization and all three pinned codec journeys passed. Preview failure, cancellation and finish priority preserve the complete recording. See evidence/partial-and-hosts-01.log.
- M2.18 `324c2b3`: all MCP arguments use stdin. Both stdio tests and the parity ledger passed. See evidence/mcp-private-stdio-01.log.
- M1.03 `a3930cd`: the private instruction receipt, restored backup and three database upgrade tests passed. See evidence/instruction-storage-01.log.

- M4.08 `f8bb4ed`: 13 Rust voice tests, scoped policy regression, three authenticated journeys and pinned codecs passed. Denied speech cannot be revived, and selecting the same agent picks up a reloaded transcriber. See evidence/live-voice-bindings-03.log.

- M8.09: the read-only Cloudflare zone lookup on 2026-12-15 returned one active, unpaused full zone for pilsner.app. No DNS or deployment change. See evidence/pilsner-app-zone-01.json. Use the prefilled Wrangler verification URL for future device requests.
- M9.10 `a9f28a2`: 296 Rust tests, 28 offline journeys including SSH teardown, and exact checksums for all 6,493 files passed in the standalone build. Five PostgreSQL tests run separately. No remaining containers or volumes; private engine stopped. See evidence/export-ci-a9f28a2.log.

- M4.05 `d980fa3`: ten connection and framing tests, SSH child cleanup including failures, pairing and tunnels passed. See evidence/ssh-reap-01.log and evidence/ssh-reap-regression-01.log.
- M4.08 `dac20fd`: 12 dictation tests, six managed-host tests and two pinned codec journeys passed, including same-ID socket isolation, replay, cancellation and reaping. No microphone or live speech model. See evidence/dictation-codec-01.log.
- M2.18 `b52616b`: 284 Community tests passed, five PostgreSQL tests run separately. Six managed tests, builds, formatting and strict Clippy passed. See evidence/combined-voice-notify-01.log and evidence/managed-voice-modes-01.log.

- M2.18, M4.08 `c2191b6`: seven offline MCP journeys passed including the separate corrected notification rerun. The forge simulation read page two, reported a stale snapshot beyond the cap, redacted check names and deduplicated notices. See evidence/combined-voice-notify-journeys-01.log and evidence/mcp-notify-dispatch-02.log.

- M2.18 `bbbfafa`: both integrated reruns passed at normal deadlines. Session close and resume took 16.4 s; schedule edits and removal took 7.5 s. The targeted recovery and policy run passed all 15 tests. See evidence/retest-close-schedule-02.log and evidence/registration-recovery-01.log.

- M4.08 `fcc3e4f`: the pinned inbound and outbound codecs validated all five actual playback frame types. Test inputs stayed off the command line. See evidence/voice-codec-02.log.
- M2.03 `535e11b`: all five worker checks passed in 2.03 s at unchanged readiness limits. See evidence/registration-recovery-01.log.
- M6.02 `1419605`: two Enterprise cursor tests passed with managed hooks enabled, including atomic failure and retry. See evidence/enterprise-schema-transaction-01.log.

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
