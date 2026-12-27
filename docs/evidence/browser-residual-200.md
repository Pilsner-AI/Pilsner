# Browser residuals at 2235d725

The production Chromium sweep at `2235d725` ran 37 cases. It passed 11,
failed 25, and skipped one. No cases were retried. The integrated archive
Undo file passed 11 of 14, including checkout retention with untracked
bytes and queued rearchive. Its remaining failures are tab retention while
Undo is held, a loading flash when restoring multiple agents, and the
missing Unarchive action for an individual archived agent. The integrated
queued rearchive coverage already exercises the earlier fixture's intent.

The subagent origin fixture now enables the Rust tool setting in its
isolated daemon home. With the Rust MCP binary built, all five local pane
placement and navigation cases passed. Three remote fleet scenarios fail
because the managing daemon does not offer the requested host operation.
The other two subagent fixture files used a reserved parent label to create
children across workspaces. Direct scoped Rust creation refused this target
as outside the launch workspace, so this check remains in place.

The waiting file still lacks its expected background shell and waiting
states. Running indicators failed before sampling its measurements because
the running loader or status ring did not appear. Its frame comparison was
skipped by the existing fixture gate.

The fork setup fixture expects explicit approval to run setup from a change
request. The Rust host separately forbids that source after trust checks;
the diagnostic confirmed that setup still does not run. This policy was
not changed, and the row remains open.

Raw artifacts are in
`/srv/meshify/.meshify-work/build/pilsner/evidence/web-200`:
`browser-baseline.json`, `subagent-origin-qualified.json`, and
`subagent-cross-workspace.json`. See `fork-setup-final.json` for the
diagnostic with the uncommitted UI experiment.
