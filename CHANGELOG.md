# Pilsner

Beta downloads are prereleases until the Community qualification record is complete.

## 0.2.0-beta.4 - 2026-12-30

- Start with the Linux x86-64 host and the matching browser workspace from one download.
- Resume an interrupted session and keep reviewing changes from the same workspace.
- Update the Node build toolchain, the browser editor and shared dependencies, including fixes for the archive and path matching packages.

## 0.2.0-beta.3 - 2026-12-27

- Publish the corrected Linux beta archive from the Rust release build
- Open a registered Git worktree, compare local branches with their remote, or start from a pull request
- Keep a saved conversation when its first prompt fails, then retry from the chat

### Security

- Review the exact commit and approve setup before a pull request workspace can run its first script
- Limit subfolder diffs to the registered directory, including when a rename crosses that boundary

### Added

- Opt in to a fresh continuation prompt after a confirmed graceful Codex interruption on a trusted local Unix host
- Automatically archive a clean, idle checkout after its exact pull request head merges, with manual restore
- Pin a Hub trigger to the worker settings and revision validated when you deployed it

### Improved

- Refresh changed diff bodies without resending every file in a large review
- Keep the Android Explorer width when reopening a workspace or unfolding a device

### Fixed

- Keep terminal and chat drafts separate when switching launch modes
- Refresh paired host capabilities after restart and keep cached usage scoped to the active session
- Keep pairing QR tiles inside narrow mobile sheets
- Make Metro lazy-chunk warmup tolerate optional source-only routes
- Increase the CLI Tokio worker stack for nested agent and worktree launches
- Align the burst-stream regression fixture with terminal-frame normalization

## 0.1.0 - 2026-12-25

- Private Linux development preview for running coding agents on a self-hosted Rust daemon

### Added

- Create isolated Git worktrees, run terminal sessions and review changes in the same workspace
- Reconnect to the host to continue a saved conversation
