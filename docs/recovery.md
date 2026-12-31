# Recovery

## Resume after a graceful restart

On a self-managed Unix host listening on loopback, the local owner can enable
restart recovery in Host settings. It defaults off. A clean, interrupted
Codex conversation in a trusted workspace can receive one fresh prompt
on the next startup. The default is “Resume working.” The provider must
confirm cancellation of the same native turn and thread. A crash, tool
activity, queued work, an explicit stop or changed launch authority leaves
the conversation for manual review. The original prompt is never replayed.
Review the last provider result before manually continuing uncertain work.

Restoring a database disables this opt-in and clears the custom prompt.
Disable recovery before downgrading; the separate private
`restart-recovery.json` is not required by earlier hosts.
See [restart verification](evidence/restart-recovery-219.md).

## Importing another harness

Choose **Import session** on **New workspace** to look for recent sessions
on the connected host. See [the import guide](imports.md) for the picker,
workspace scope, and options for sources that require a terminal.

Pilsner imports Paseo into a fresh host with `pilsner import paseo`, and it can
attach native Codex and OpenCode sessions without replaying a prompt. T3 Code
threads are read from `userdata/statev2.sqlite` (or the legacy
`state.sqlite`) with:

```sh
pilsner agent import THREAD_ID --provider t3code --source ~/.t3code --cwd PATH
```

Claude Code, Pi, Oh My Pi, ACP/Copilot and Muse can use a portable JSON or JSONL
export:

```sh
pilsner agent import SESSION_ID --provider pi --source /private/export.jsonl --cwd PATH
```

The import reader only accepts complete text exchanges, leaves the source
unchanged, checks an embedded session identity when supplied, and bounds the
history before the host transaction starts. Credentials, tools, extensions,
attachments and running processes stay in the source installation. Review the
resulting idle agent before sending a new prompt.

## Restore a retired worktree

`pilsner workspace archive ID --force` and `pilsner worktree archive NAME
--force` can move an idle managed checkout intact to a recovery path. The
archive leaves the branch, Git index, and tracked, untracked, and ignored
files in place at that path. Use `pilsner workspace restore ID` as the local
owner to return the checkout to its original location and unarchive it.

The host records the checkout's Git identity before the move. If the daemon
stops during a move, retry restore after restarting it. Restore verifies the
Git links and refuses an occupied original path, missing identity record,
or conflicting checkout. It does not create a fresh checkout. Leave both
locations intact until you have identified the conflicting files and moved
them independently. Keep the hidden creation and retirement records with
the worktree bucket when copying or restoring a home.

## Interrupted explorer operations

On Linux, duplicating a directory prepares a private sibling under
`.pilsner-copy-*` before publishing the copy. A crash may leave a partial
copy there. The original is not moved. The explorer hides these staging
names and never sweeps them on retry.

A confirmed folder deletion on Linux moves the directory to the private
daemon home's `workspace-trash/.pilsner-remove-*` folder. The receipt
`original.json` records the workspace root and relative path. The `tree/`
directory holds the original contents. The host leaves the folder in place
if the trash is on a different filesystem; it will not copy and erase it
instead. The app does not expose a restore or empty-trash button.

To recover a folder, stop edits and the daemon, back up the receipt and
tree, and inspect the contents locally. Move the tree back only after
verifying the original path and confirming that nothing has been created
there in the meantime. If the original path is occupied, recover into a
new directory for comparison. An older host may have left a
`.pilsner-remove-*` sibling near the original path; check there and consult
a workspace backup for any contents that host had already removed.

## Host database

`pilsner --json daemon backup` takes a consistent snapshot of the local
host database while the daemon is running or stopped. Keep the returned
file in private storage. The host also saves an automatic snapshot in
`backups/` before upgrading an existing database. It stops the upgrade if
the copy cannot be written or verified. These snapshots include committed
WAL data and do not require separate sidecars.

For rollback, use the previous binary and restore the corresponding automatic
snapshot into a new empty home (e.g. `before-v20-to-v21-*.db`). The
snapshot predates the upgrade: edits made afterward are not part of it.
Keep the newer home intact until you have checked the restored data.
Schema 31 preserves heartbeat and agent completion markers on queued
turns. A version 30 host cannot open that database. To roll back, use
the pre-upgrade snapshot and reconcile any later agent runs before
re-enabling schedules; replaying those runs can duplicate their work.
Rehearse the two versions with
`python3 -B tests/host_upgrade.py PREVIOUS_PILSNER CURRENT_PILSNER`.
This uses disposable homes, random loopback ports and no provider.

Schema 32 preserves removed project registrations for recovery. Reopen an
archived workspace to restore the project and its previously active agents.
Its files stay on disk. A version 31 host needs the pre-upgrade backup, not
the upgraded database. Recheck any removals made after that snapshot.

For a database-only recovery, stop the original, then run
`pilsner --home NEW_HOME daemon restore SNAPSHOT.db`. This is local-only,
requires an empty data directory and never overwrites existing files. Use a
new private home and check that the returned server ID matches the expected
host. An older supported database upgrades at its next start. Inspect the
restored projects and held operations before resuming work. The snapshot
excludes worktrees, original upload files, runtime credentials, identities, configuration, Hub,
pairings and the separate automation database. Restore those from a complete
backup as applicable.

## Reclaiming upload space

On Unix, stop the selected daemon. Run `pilsner daemon uploads` as the
owner to inspect aggregate counts and payload bytes. The default is a
dry run, with a 30-day cutoff. Use `--older-than-days 90` to choose
a longer retention period. The host checks the live database, held
and pending prompts, retired and archived timeline records, and each
local database snapshot in `backups/`. It holds the host lock through
verification and removal. The command refuses a missing or running home.

Check unsent drafts and attachments kept only by your clients before
pruning. The host cannot see these or snapshots stored elsewhere.
To remove eligible files after reviewing a dry run, repeat the command
with the same age and `--prune`. Both the receipt and the payload must
be older than the cutoff. The command never prunes automatically.

An unreadable database, unexpected backup entry, invalid receipt or
interrupted staging directory stops maintenance. An interrupted prune
may have removed a subset. Keep the daemon stopped and preserve a cold
copy before inspecting `upload-prune/` or `uploads/.*.pending`. Restore
from a known complete backup when the files cannot be verified. Do not
merge partial directories into a published upload.

## Full home backup

Keep the private `uploads/` tree, including each hidden receipt, with the
host. Restore it under the same absolute home path and preserve ownership
and permissions. A database snapshot alone preserves the bytes of waiting
prompts but cannot regenerate historical thumbnails. A missing preview does
not prevent reading the transcript. Never substitute a file of the same name:
the host checks the original upload digest.

A cold copy keeps the host database, host identity and pairings (including
`identities/links/owner.db`), configuration, automation database
(`automation/schedules.db`), and managed worktrees and their setup journals.
Keep every database and any SQLite sidecars it has at the time of the copy
together. Back up external project checkouts separately, including their
`.git` directories, local branches, uncommitted files, and any Git
administrative data outside the checkout. Git links a managed worktree and
its source repository in both directions.

Stop the daemon, the local automation service, and any connectors or other
processes that can write this home or the project checkouts. Close terminal
sessions and workspace services before the stop if they can still write files.
A daemon stop can leave the terminal worker running. Wait for all writes to
stop before copying. For a service managed by a supervisor, stop it through
the supervisor and prevent it from restarting during the copy and restore.

For example, on Unix, set `home` and `project` to the absolute source paths
and `backup` to an existing private directory outside them. Repeat the
project copy for each external checkout:

```sh
umask 077
pilsner --home "$home" daemon stop
# Wait until "$home/runtime/endpoint.json" is gone. Confirm other writers are stopped.
tar --exclude=./runtime --exclude=./hub-credentials.json --exclude='./.hub-credentials*' \
  --exclude=./hub-worker.json --exclude=./.hub-worker.lock -C "$home" -cpf "$backup/host.tar" .
tar -C "$project" -cpf "$backup/project.tar" .
```

Use new archive names and store the archives privately. Do not follow symlinks
when packing; back up persistent targets separately if you need them.
Exclude the entire home `runtime/`: it holds transient credentials, endpoint
and worker records, locks, and sockets. The replacement daemon creates its own
endpoint and local credential. Terminal sessions and in-flight processes
cannot be recovered from the archive.

The example also excludes the local Hub CLI login, worker registration,
temporary files and locks. Use `pilsner hub login <origin>` after restoration.
Revoking the original approval key invalidates delegated logins on all hosts.
Revoke abandoned worker registrations separately before enrolling a replacement.
If `pilsner hub status` reports an unknown registration outcome, inspect the
Hub directory for the recorded worker name. Revoke any abandoned registration
before using `pilsner hub disconnect --force` to release the local reservation.

Back up provider session stores, external configuration and credential files,
and any client-side host registries separately when needed. A preserved native
session ID does not recreate a provider's conversation. Hub is a separate
service: back up its configured SQLite database or PostgreSQL database and
deployment configuration using its own procedure.

## Restore a stopped installation

Extract only trusted archives, as the account that will run the daemon. Use new
empty private directories on the destination filesystem:

```sh
umask 077
mkdir -m 700 "$restored_home" "$restored_project"
tar -C "$restored_home" -xpf "$backup/host.tar"
tar -C "$restored_project" -xpf "$backup/project.tar"
```

Check that the restored home has no `runtime/`, and keep the home and its
private subdirectories accessible only to the daemon account (mode `0700`).
Keep credentials and pairing stores private (mode `0600`). Preserve project
file permissions, including executable bits. Review `config.json`, especially
`trustedWorkspaces`, provider commands, relay and listener settings, and
absolute credential paths. Remove trust for any checkout whose contents or
ownership you cannot verify before allowing it to run commands.

Park the stopped original and install the newly extracted directories at the
original absolute paths. Set `parked_home` and `parked_project` to unused
paths on the corresponding filesystems. Check that they do not exist before
running these moves:

```sh
mv "$home" "$parked_home"
mv "$project" "$parked_project"
mv "$restored_home" "$home"
mv "$restored_project" "$project"
```

Keep the original and backup until validation passes.
The database stores absolute workspace paths, and Git worktree metadata can
also point to the old path. Starting a copy under a different `--home` does not relocate these paths.
Before publishing its endpoint, the daemon refuses host-created worktree
registrations that point outside the selected home or whose existing Git links
conflict with the registered checkout. Database restore applies the same check
before installing the snapshot. Neither operation rewrites a path, a checkout,
or Git metadata.

A missing checkout or repository at the expected location is reported without
blocking unrelated workspaces. Database restore reports the total in
`missingManagedWorktreeCount` and up to 128 IDs in `missingManagedWorktrees`.
All registrations are checked even when the report is capped. Restore the missing files at the
recorded paths before using those workspaces. A refusal names the conflicting
managed workspace; leave the original parked, restore the checkout and Git
administration at the paths recorded in the backup, and retry. Never run two
copies of the same host identity at the same time.

Start only the daemon for the first inspection. Temporarily keep remote
access isolated if the backup predates device removals or permission changes:
restoring a backup also restores the pairing grants it contained.

```sh
pilsner --home "$home" --json daemon start
pilsner --home "$home" --json workspace list
pilsner --home "$home" --json logs "$agent"
pilsner --home "$home" --json queue list "$agent"
pilsner-automation --home "$home" list
git -C "$worktree" status --short
```

Compare the server ID with the source and confirm that checkouts and history
are readable. Review held prompts and verify current pairing scopes. Start
automation and connectors only after reviewing the restored schedule and
operation state; an enabled schedule can dispatch once the scheduler runs.
Promote a held message only after reviewing it and checking the provider's
state.

The Unix rehearsal in `tests/home_recovery_journey.py` takes the absolute path
to the built `pilsner` binary. It uses Node 22, Git, tar, the sibling relay
and automation binaries, and a synthetic provider on a disposable loopback
installation.

If a provider's final response was not durable at restart, inspect the provider's
history and the Pilsner timeline before resubmitting. Pending messages are held.
After an unexpected shutdown, inspect `pilsner logs AGENT` and
`pilsner queue list AGENT`. Replaying a creation receipt does not dispatch a
held message. Promote a reviewed queue item explicitly when ready.
The terminal worker may survive an ordinary daemon restart. Reattach through
terminal list and capture instead of starting another copy of a shell command.

If Codex disconnected during a conversation rewind, run
`pilsner agent rewind status AGENT`. A lost reply or host crash can leave an
unused fork. Pilsner keeps the original selected and blocks new prompts and
archival while the outcome needs review. Inspect the original first. To keep
it, use `pilsner agent rewind keep-original AGENT REQUEST_ID` with the ID
from status. The host verifies the original native thread and its turn count
before releasing the hold. If verification fails, preserve the database and
both threads for inspection. See codex-rollback.md.

OpenCode can restore both conversation and files. As the local owner,
run `pilsner agent rewind from AGENT SEQUENCE --mode both` only when
you intend to revert the files from that prompt onward. A plain
conversation rewind never implicitly opts into file restoration. Use a
registered Git checkout with no nested registrations or other active
agents. The host checks the current checkout against the provider's
snapshot before restoring; save newer edits separately and review them
before retrying. Keep the original native session and snapshot cache.

After an interruption, inspect `pilsner agent rewind status AGENT`. If the
original session was reverted, `keep-original` also restores its previous
file state. It requires the same prompt boundary, original snapshot and
current file permissions. If verification fails, preserve the checkout,
database and native snapshots, and resolve the mismatch before resuming.

The importer stages before publication. Use a dedicated, previously unused home.
Run import paseo --report to inspect exclusions. With the destination host stopped,
import paseo --rollback parks a marked imported database without deleting it.
An unrecognized database or remaining sidecar blocks parking.

## Unconfirmed terminal closure

A normal restart keeps the terminal worker and running shells. Only use
the separate close-terminals action after reviewing the affected work.
If a worker cannot prove exclusive registration or a terminal is not bound
to an active workspace, the host refuses the whole request. Inspect the
shells and services first. Close an unbound terminal individually only
after identifying it. Do not signal a PID copied from a status report.

If the worker loses its confirmation, the current daemon stays available.
Its owner status reports the worker PID and an unconfirmed outcome. A
preserving restart carries the private `runtime/terminal-drain.json`
receipt forward and does not repeat the request. A fresh explicit attempt
can clear it after the same worker generation confirms closure. If that
worker no longer exists, keep the receipt and inspect the old host before
further cleanup. A different worker or an empty listing cannot confirm
the previous operation. Do not move a runtime directory between machines.

## Unconfirmed paired prompts

If MCP cannot confirm queue admission, inspect the destination agent and
pending prompts. Retry only the original request with its original key
and registration. It may have reached the host before the connection
closed. The same key cannot follow a replacement registration. After
re-pairing, check the destination before deliberately submitting new
work. A new key is a new operation, even if the text is unchanged.

## Unconfirmed Hub changes

Check Devices or run `pilsner hub status` using the original private home.
Do not launch a second registration or edit the worker file by hand.

- If the connector loses a `finish_execution` reply, it can retry a transport
  failure once with the identical arguments and capability. Check activity
  for the original run and step before taking further action. A completed
  step can already have released its successor. Preserve connector state
  and the daemon home; the next eligible claim can reconcile using the
  existing job journal and creation receipt. Do not create a replacement
  agent, change the result, or mark the run failed based on a timeout.
  A replaced lease cannot use the previous capability. If the run has
  expired, inspect the local agent for work that completed independently.
- Enrollment: if the connection failed after submission, check Hub for the
  reserved worker name. Revoke an abandoned registration on Hub before
  using `pilsner hub disconnect --force` to forget the local reservation.
  Enroll again with a fresh one-use grant.
- Permission change: the saved connector stops while the target is
  pending. Verify the worker identity, revision and scope on Hub. The
  CLI can reconcile by repeating the same `hub permissions revoke hub.execute`
  or `hub permissions grant hub.execute --allow-workspace ID` operation
  with the complete original set. If Hub still has the prior revision,
  this can apply the intended change, so verify the selection first.
  Never substitute another workspace to resolve an interrupted grant.
- If a workspace was archived during a grant, leave the connector stopped.
  Resolve or revoke the remote worker before starting with a different set.
  Verify the exact saved allowlist and local provider restrictions before
  restarting the connector. A connected status alone is not permission to run.

## Interrupted skill changes

The private host file `skills.json` contains the saved selection and any
unfinished change. Each provider directory is published separately.
After an interruption, inspect the current state in Tools. Reapply the
intended selection explicitly, reviewing removals again. A status read or
daemon restart does not resume a deletion. Move local edits to a separate
skill before retrying; do not delete or forge the ownership marker. A
hidden `.pilsner-stage-*` directory can remain after a crash or a race.
Inspect it with the daemon stopped and preserve any unfamiliar contents.
