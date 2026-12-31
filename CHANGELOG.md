# Pilsner

Beta downloads are prereleases until the Community qualification record is complete.

## 0.2.0-beta.5 - 2026-12-31

- Direct a swarm from the workspace menu and review what each agent did before the next step starts
- Run an experiment on a connected machine, compare results and decide which measurements to keep
- Dispatch a pinned measurement or agent request to a paired host with explicit permission from both sides

### Security

- Prefer TLS for new public host connections and clear the entered password if the destination changes or encryption is disabled
- Update WebSocket, YAML and file matching dependencies

### Added

- Set time, provider cost and concurrency limits in the visual workflow editor
- Keep evidence with each attempt and record a reason when overriding a blocking evaluation
- Review queued work, experiment results and agent requests across hosts in Needs you

### Improved

- Reconnect to an existing run after an outage and check its receipt before retrying
- Start new databases on the current schema while retaining upgrade and backup recovery for earlier betas
- Follow step-by-step guides for Swarms and Research, with terminal commands available separately

### Fixed

- Keep a captured photo with its original draft when you switch workspaces
- Refuse a stale provider switch if the conversation changes while an attachment uploads

## 0.1.0 - 2026-12-25

- Private Linux development preview for running coding agents on a self-hosted Rust daemon

### Added

- Create isolated Git worktrees, run terminal sessions and review changes in the same workspace
- Reconnect to the host to continue a saved conversation
