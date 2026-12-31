# Workspace configuration

Open **Project settings** for the project you want to change. Review the
worktree setup commands and named scripts there, then save. Saving the
configuration does not run setup. To test a setup change, commit it to
the starting branch and create a new worktree from that branch. Use
**Workspace scripts** to run a named task in an existing checkout.

## Configure the file directly

Put `pilsner.json` at the workspace root. Pilsner also reads `paseo.json` when
there is no `pilsner.json`. If both files are present, `pilsner.json` supplies
the entire configuration and the inventory reports a conflict. A malformed
`pilsner.json` reports an error and never activates `paseo.json`.

```json
{
  "worktree": {
    "setup": ["npm ci", "npm run build"],
    "terminals": [{ "name": "logs", "command": "tail -f app.log" }]
  },
  "scripts": {
    "test": { "command": "npm test" },
    "web": { "type": "service", "command": "npm run dev", "port": 3000 }
  }
}
```

In project settings, editing a legacy file creates `pilsner.json` and leaves
`paseo.json` intact. The editor retains unedited command forms and extension
fields. Save requires a registered project, file read and write access, and
project setup permission. Archiving every checkout hides project settings.
Saving does not execute setup. Commit setup changes to the branch used as
the base of new worktrees.

If a save conflicts with another edit, reload and reapply your change.
The compatibility revision records modification time and byte length.
External edits that preserve both values can evade detection between reads.
The final filesystem check and atomic publication are separate; a concurrent
external editor does not participate in the host's writer lock.

Setup and teardown accept a command string (including a multiline shell script)
or a list of commands. Services can omit `port`; ports, when present, must be
integers from 1 to 65535. Terminal preset names are optional. The parser accepts
unknown fields for compatibility, but rejects invalid values in the supported
fields, non-files, symlinks, and files larger than 256 KiB.

Reading and listing configuration never runs it. Worktree setup runs only when
the host explicitly trusts the source; config fields cannot grant trust. A setup
error leaves the checkout available for inspection. The reader also exposes
teardown commands and terminal presets for host integrations. It does not
launch them itself.

If a newly created managed worktree was blocked for lack of trust, inspect
the checkout and its setup commands. The host owner can add both the
source checkout ID and the worktree ID to `trustedWorkspaces` in the host's
`config.json`, then run `pilsner daemon reload` and
`pilsner workspace setup WORKSPACE_ID`. Setup requires copy and script
permission. The command returns `started` when accepted; use the setup
view to check completion. A second request reports `already_allowed`.
An interrupted or failed setup requires manual inspection and never runs
again through this command.
The command is unavailable from an agent launch or through the SSH bridge.

Pull request and merge request checkouts always start with scripts blocked.
Review the commit shown in Setup and the commands it contains. Trust both
checkout IDs as above. Only a local owner on a loopback host can then
choose **Run setup**. The host checks the detached commit, repository
identity and clean status at reservation and again before running commands.
Any local edits or additional files, including ignored files, prevent setup.
It never copies ignored source files into a change request checkout. Start
an ordinary script only after this setup has completed.

`pilsner_workspaces::config::read` reports the selected file, conflict status,
and the parsed configuration or error. `script.list` returns script and service
metadata without command text. `service.list` includes configured services
alongside the existing runtime list.
