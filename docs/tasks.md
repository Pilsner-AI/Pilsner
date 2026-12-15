# Pilsner work queue

Each row has an owner, a concrete exit check and a reference to the result.
Update this file when a task starts, changes hands, is blocked or passes.
Keep completed evidence in [progress](progress.md), release dependencies in
[backlog](backlog.md) and individual compatibility checks in [parity.json](parity.json).

| Task | State | Owner | Exit check or evidence |
| --- | --- | --- | --- |
| M0.03 Storage layout | Verifying | Coordinator | SSD paths and all 26 original linked worktrees verified; confirm the relocated deploy identity by pushing main. |
| M2.03 Terminal cleanup | Active | Terminal worker | Retire workers left behind by removed test homes; preserve live PTYs across daemon restarts. |
| M8.09 Product site | Active | Coordinator | Review the three reference sites, build a responsive product demo and verify desktop, phone, keyboard and existing account routes. |
| M8.09 Domain | Active | Coordinator / owner | Verify pilsner.app access through the official Cloudflare CLI; keep the public site and purchasing disabled until approved. |
| M2.18 MCP workspace tools | Pending integration | Coordinator | Validate discovery, metadata, ID scope, permissions and restart through the real stdio process. Use a new worktree for any follow-up to the paused fork-context worker. |
| M9.10 Community export | Next | Coordinator | Build from allowlisted sources and verify checksums and standalone CLI journeys after integration. |
| M0.08 GitHub administration | External | Owner | Current development uses direct main pushes. Organization migration, GitHub App and PR workflow follow the core build. |
| M8.12 Payment qualification | Deferred | Owner / coordinator | Use Stripe test mode only when the purchasing flow needs it; no production charges. |

## Recently verified

- `5069cc3`: workspace labels, pins, agent metadata, replay and browser restart.
- `cf2386b`: project name overrides, migration and two-browser synchronization.
- M5.07 `38d8bd5`: deterministic reply retry boundaries at 1,999 and 2,000 ms.
- M3.04: pinned directory cursors, Chromium offline reconciliation, 247 workspace tests and strict Clippy.
