# Pilsner

Beta downloads are prereleases.

## 0.2.0-beta.7 - 2027-01-02

### What's new

- Use Page Guide in the desktop browser to highlight a visible control, preview the choice, and move keyboard focus without clicking it.
- Turn a Page Guide note into an unsent draft. Review the text and choose when to share it with an agent.

### Working across devices

- Check which host will receive your audio before recording. Switching hosts keeps dictation with its original conversation.
- See the difference between a rejected Research decision and one awaiting confirmation. Keep your draft while refreshing a paired host.
- Reopen a newly paired host as its workspace access arrives. On small screens, close Explorer with one accessible control.

### Fixes

- Release the microphone if recording is interrupted during startup and explain when no audio was received.
- Keep the Mac desktop app readable when another user installs it.

## 0.2.0-beta.6 - 2026-12-31

- Use one Pilsner installation for local work and licensed Enterprise hosts
- Check an Enterprise license with the installed tools and use the same host package for a managed deployment

### Improved

- Open Enterprise Setup from the direct desktop app, confirm the organization and machine, and activate with a one-use invitation
- Keep local work available without a Pilsner account or license

### Fixed

- Refuse a managed desktop connection if its license or policy is no longer valid, without switching to local owner access
- Restore secure Relay connections in independently built mobile clients
- Fix a Windows build error in Swarm measurement dispatch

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
