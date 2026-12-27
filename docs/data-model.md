# Host storage

A dedicated private home contains data/pilsner.db, a runtime directory, durable
identities, worktrees, logs and replaceable caches. SQLite uses foreign keys, WAL,
a bounded busy timeout and transactional schema changes. Unsupported versions,
unrecognized existing tables, zero-length databases and orphaned SQLite
sidecars fail startup. Existing schemas are backed up under a reserved writer
lock before migration. See recovery.md.

The host and migration crates share the following numbered schema transitions:

| Version | Change |
| --- | --- |
| 1 | Host reader version, lexical project roots, workspaces, agents, timeline, queue, operations, pairings, schedules and import receipts |
| 2 | Nullable agent mode; absent values do not alter legacy creation hashes |
| 3 | Optional external client message ID distinct from the internal dispatch ID |
| 4 | Per-agent queue revision and enqueue time; existing rows use the last known agent update time |
| 5 | Durable Codex rewind receipts, one unresolved request per agent, retirement markers and active timeline index |
| 6 | Nullable latest provider usage per agent and an index on retained usage samples |
| 7 | Optional provider thinking selection; omission preserves earlier agent creation receipts |
| 8 | Durable archive time, labels and internal visibility, with workspace and host archive indexes |
| 9 | Workspace archive dates, independent host and per-workspace archive revisions, and a partial index on non-retired user turns |
| 10 | Per-agent provider options. Existing agents and imports start with an empty object; the empty object is omitted from historical creation digests. |
| 11 | Normalized queue attachments and private queue_images rows, deleted with their message. Pre-upgrade prompts retain their identity. Minimum reader 11. |
| 12 | Optional queue sender metadata. Unsourced rows and historical operation digests are unchanged. Minimum reader 12. |
| 13 | Optional provider target on a queued prompt and a partial index on active switch markers. Minimum reader 13. |
| 14 | Agent metadata, host label catalog and 256-event workspace label journal. Minimum reader 14. |
| 15 | Optional project name override and archive revision invalidation. Minimum reader 15. |
| 16 | Provider-bound private agent instructions saved atomically with creation. Minimum reader 16. |
| 17 | Scheduled run workspaces, source ownership, initial message identity and archive settlement. Minimum reader 17. |
| 18 | Indexed outcomes for individual sends with a recorded turn behavior. Minimum reader 18. |
| 19 | Small custom icon revisions on projects, with separate bounded image blobs. Minimum reader 19. |
| 20 | Durable manual attention reason and timestamp. Starting a turn clears these fields. Minimum reader 20. |
| 21 | Optional deferred finish timestamp while the next queued turn is ready. Claim, close and crash recovery discard it. Withdrawal or hold of the last ready continuation restores the original completion timestamp. Minimum reader 21. |
| 22 | Private optional queue output schema and latest structured turn boundaries. Existing and imported queue rows have no schema. Minimum reader 22. |
| 23 | Per-agent environment stored separately from public records, scoped to the originating provider profile. Imports have no overrides. Minimum reader 23. |
| 24 | Partial index on native session IDs in session-start and provider-switch events. Includes retired references. Minimum reader 24. |
| 25 | Forge receipts bind each graphical pull request change to its resolved target, plus the confirmed number and URL for creates. Minimum reader 25. |
| 26 | Parent-bound native Codex children, independent epochs and retained rows, turn replay keys, tool summaries and current provider session lookup. Minimum reader 26. |
| 27 | Graphical creation receipts, indexed resource references and deletion triggers. Minimum reader 27. |
| 28 | Private provider-bound agent tool policies. Existing agents have no saved rules. Minimum reader 28. |
| 29 | Per-agent MCP server settings live outside public directory records and are deleted with their agent. Minimum reader 29. |
| 30 | Mobile push registrations store owner and token digests, encrypted tokens, notification preferences and a 48-hour lease. Minimum reader 30. |
| 31 | Optional queue `turn_trigger` records host-assigned heartbeat and delegated completion context. Existing prompts retain a null trigger. Minimum reader 31. |
| 32 | `projects.archived_registration` hides a retired project without deleting its workspaces, history or checkout files. Prior registrations remain visible. Minimum reader 32. |
| 33 | `workspace_merge_archives` remembers each managed workspace's automatic archive by repository, change number, and merged head. The record survives restore, preventing that merge from archiving the workspace again. Minimum reader 33. |
| 34 | `provider_children` identifies Codex or Claude and stores an optional description. Existing rows remain Codex. `claude_plan_history` stores the resolved plan separately, keyed by agent and timeline sequence. Deleting the timeline row also removes the plan. Minimum reader 34. |

Resolved Claude plans are limited to 32,768 characters. The host returns
their Markdown only to a local owner requesting Claude plan history.
Ordinary event history and activity logs retain the decision without the
plan text. Restore the pre-upgrade snapshot to return to schema 33.

The trigger is stored with the queued message and follows it through a
restart. The host preserves the prompt for provider input and uses the
trigger to distinguish automated timeline entries from user messages.
Editing the prompt clears the marker. Client-supplied text or labels
cannot manufacture a scheduler trigger.

The mobile push encryption key is separate from SQLite. Preserve
`identity/mobile-push-key.json` privately when moving an existing host.
An unrelated key cannot decrypt the restored records. See
[mobile push delivery](mobile-push-adapter.md) for the local handoff contract.

`agent_tool_policy` holds the effective rule set separately from public
agent records and queue entries. Creation commits it in the same transaction
as the agent. The caller's policy is part of the receipt digest; omitting
it leaves the previous digest format intact. A child inherits its parent's
unmatched denial, never the parent's approvals. Deleting the agent removes
the rules. Launching the same agent on a different provider profile fails
before the switch, since reusing a saved approval across profiles is unsafe.

`wire_creations` binds each resource kind and idempotency key to a digest
and the last committed public snapshot. It stores no copy of the request.
The host claims the key before starting work. Each transition advances the
revision once, checks that referenced records still exist and records the
next unfinished stage. A terminal row has no unfinished stage. Deleting a
resource removes its descriptor from the receipt without freeing the key.

On restart the host marks unfinished requests failed with an unknown outcome
and retains any committed IDs. A client can inspect the snapshot without
repeating setup or sending the first prompt again. Pre-27 operations keep
their original workspace, worktree and nested agent keys; the new receipt
wraps those results when an old request is retried.

A child is identified by a generated ID under a recorded parent. An explicit
spawn binds its provider thread digest, root session digest, spawning tool
and optional nested parent. Its position gives it a stable display name.
Each parent supports up to 64 children and 16 levels. Each child retains
512 projected rows, 512 recent turn keys and 256 tool identities. A large
text update is split on UTF-8 boundaries and committed atomically. Child
rows cascade on agent deletion. Existing Paseo child scopes are still
reported as unsupported during import.

The separate automation database now uses schema 5. It projects the
heartbeat name and agent ID on writes and indexes active rows. Pausing,
resuming and editing change the activation generation, including changes
within one second. Run bookkeeping does not. Pre-upgrade snapshots are
published under `automation/backups/` after SQLite integrity and version
checks. A read-only inventory can open older schedules without migrating
them or creating an empty database.

The schema contributes to the request digest and queue byte budget.
Claim stores the user event sequence in `run_output_turn` and terminal
publication sets the end sequence. Later ordinary messages leave this
boundary intact. A repeated structured run can read its original answer
without a second copy of the response or exposing a retired turn.

The send outcome stores only the message ID, agent ID and state. It changes
in the queue transaction at admission, claim, accepted steering, withdrawal
and turn settlement. A hold is read from the live queue so promotion and
recovery do not conflict. Previously accepted messages without an outcome
are never backfilled as successful. Imported prompts remain inactive.

A manager reserves a `paired_prompt` operation before requesting remote
queue admission. Its digest binds the destination, registration ID,
exact agent, queue intent and original UTF-8 prompt. The manager stores
the digest and an opaque message ID, not the prompt or the device grant.
An exact retry recovers that ID even after an unconfirmed reply. The
destination owns the independent device-scoped queue receipt. Only a
matching acknowledgement can mark the manager's operation completed;
a replay still checks current authorization and the remote receipt.

Project registration keeps the original name and lexical root. A rename
sets only `custom_name`; a reset clears that column. Fresh Paseo imports
retain both displayName and customName. Where an older import stored only
one resolved name, that name remains the fallback.

Graphical add and open canonicalize the input before registration. Separate
`project_add` and `project_open` operations bind a request ID to its resource
in the same transaction. An open replay cannot retarget an archived workspace.
`project_directory` reserves the target and a project ID before creating a
single child. Publication commits the project and `created` phase together.
A failed creation keeps its error code. After a crash, an `accepted` operation
without a confirmed outcome never repeats mkdir or silently adopts an
existing path. Inspect the directory and add it explicitly if appropriate.

The `forge` operation digest binds the request and active workspace.
`forge_operations` stores the checked repository, branch and commit
identities and applicable PR identifiers. It never stores titles or
bodies. A successful create commits its verified URL and PR number with
the completion phase. Replays check current authority against the original
target without contacting the forge. An accepted operation with no final
acknowledgment remains uncertain and cannot trigger another write.

The `stash`, `checkout_discard`, `checkout_merge` and `checkout_rename` operation kinds record a digest of
the selected workspace and requested edit. Each moves from `accepted`
to `completed` or a fixed failure code. A remaining `accepted` row
represents an unknown Git outcome on replay. Never retry the command
automatically or infer success from the current branch or stash index.
The active managed worktree comparison base lives in `metadata.baseBranch`.
All active descriptors for the same checkout and project change together.
The original worktree creation journal continues to describe setup.

The workspace settings object keeps user metadata in a nested field separate
from branch, setup, label assignments, title and pin state. Renaming or
deleting a label updates the catalog, journal and all matching assignments,
including archived workspaces, in one transaction. Import rejects a prepared
Paseo label transaction rather than mixing pre- and post-rename files.
Agent metadata and string labels are separate. Empty maps do not change
older creation receipts; replays return the current record without
reapplying old labels or titles.

Workspace archive and restore update the date and visibility in one
transaction. A repeated archive keeps its original date. Earlier imports
use metadata.archivedAt; legacy workspaces with only a boolean use the
Unix epoch as an unknown-date sort key. An archived workspace hides its
directory members without overwriting individual agent archive state.

An older archived record without an exact archive time uses its last recorded
update. New Paseo imports retain the source archive date. Archived agents keep
their native reference, timeline and settings. Internal imported helpers stay
out of the agent directory and history. The history cursor contains the last
row's ordering values and a digest of the filter, search and sort. A later
restore does not move the boundary or invalidate unrelated pages.

Agent reload counts active timeline rows from a read snapshot using
event kinds and sequence adjacency, without transferring the transcript.
Codex comparison is limited to the current provider segment. A native
`turn/started` row ties each local turn to the saved thread and turn ID.
Before appending an external suffix an immediate transaction rechecks
the session, epoch, segment, head, workspace, queue revision and absence
of active rewinds. Imported turns use the timeline append primitive so
they do not settle live sends, raise attention or schedule the next turn.

A first native Codex attachment uses the existing operations table. The
`codex_import` receipt binds a caller key to a digest of workspace ID,
provider, native thread ID and labels. In one immediate transaction the
store rejects previously attached threads (including archived, switched
and rewound references), inserts an idle agent, projects the completed
turns, verifies the resulting history and marks the receipt created.
Any failed append rolls back the entire attachment. A retry with the same
key and input returns the current agent without launching the provider.
Fresh-workspace placement replaces the workspace ID in the digest with
the placement intent, project ID and exact checkout root. The provisional
workspace ID is not an input. The new workspace commits in the same
transaction as its agent, history and receipt. An implicit existing
workspace retry resolves the original workspace from the receipt before
checking its directory, authorization and input digest.
Each turn can retain up to six public summaries, each with its own
native item ID and up to 16 ordered parts. Reload compares item order,
IDs and the exact parts, including their
boundaries. Private reasoning content is not imported. A single lookup
checks as many as 200 candidate threads against current, switched and
rewound references. The partial index excludes ordinary conversation rows.

Single-agent deletion keeps a durable `agent_delete` receipt. The digest
binds the original selector, canonical ID and workspace so a replay never
reevaluates a prefix against a different agent. Old creation receipts
remain consumed. The host checks direct automation targets under a write
reservation in the schedule database and revalidates the target inside an
immediate transaction in the host database. Queue entries, unresolved
work, children and scheduled workspace records block removal. A successful
delete removes the local timeline and rewind records and updates applicable
archive revisions. It does not erase existing backups or native histories.

Paired destinations live in a separate local registry. Version 3 added
bounded string metadata and version 4 added the disabled flag. Older
entries default to empty metadata and enabled. Disabling an entry preserves
the pinned identity and grant, and blocks new outbound work; removing it
forgets the local registration. Revocation remains an operation on the owner.

Each native usage update commits the latest public counters alongside its
timeline row. Missing counters stay absent. A turn without a new sample keeps
the previous agent snapshot, but never reports that sample as new turn usage.
Rewinding restores the latest retained sample or clears it if none remains.

Successful live turns carry the effective model and any observed input,
cached input and output token counts. The completion transaction also
stamps the final assistant row, falling back to the trailing tool if
there was no assistant reply. Two in-memory sequence numbers suffice;
the write checks the agent, turn and retirement state. A page ending
before the completion event can still display the correct footer after
a later model switch. Failed and canceled turns do not acquire metrics.

A rewind reserves the source session, timeline head and active turn counts
before invoking Codex. A confirmed fork changes the session, appends a marker
and retires the suffix in one transaction. The marker has a new sequence in
the same epoch. Retired rows remain on disk; rewind is not erasure. Pages,
search and incremental indexes omit those rows. An index cursor in a retired
suffix causes a replay of that conversation alone.

Operation receipts bind kind and caller key to a body digest and a resource ID.
A matching retry recovers the ID; a different body conflicts. A dispatch claims
the next unheld row and appends its canonical user event transactionally. A
terminal result retires the started row. Cancellation, failure and recovery
hold remaining work. A new prompt does not unhold existing messages. A
previously started external action is ambiguous after a crash. Never infer
exactly-once external execution from an internal receipt.

For an active steer, a committed steering row reserves the prompt while the
provider is deciding. An acknowledgement deletes the row and appends one
canonical user event in a single transaction. A definite rejection returns it
to the queue. An uncertain outcome or interrupted process leaves it held.
Explicit replacement preserves subsequent work on confirmed cancellation;
Stop instead revokes the grants and holds every pending prompt.

Edits change only the user text. Attachments and images participate in the
original operation digest. The queue admits at most 128 rows and 32 MiB of
serialized prompts, context and private image data per agent, excluding
inactive imports. A rejected insert or edit rolls back its revision and
receipt. The public queue includes context and an image count, never raw
image bytes. Canonical user events preserve original text, client identity
and counts. Provider-only context is assembled at dispatch.

A provider change binds the target settings to the prompt receipt. The claim
checks the authorized queue head, writes any new provider, resets obsolete
native state, appends the segment boundary and stores the user message in one
transaction. The marker records counts and source/target references. Handoff
text only exists in memory. A same-provider update retains the native handle
and does not open a new segment. A rewind cannot retire a prior segment.

Imported pending records have a distinct inactive dispatch state. Original
queue JSON, recipient counters and imported settings remain in import metadata.
A byte-identical import is a read-only receipt lookup, including after subsequent
target activity. Changed source snapshots cannot replace the destination.
Automation, pairing and Hub use their own databases. Preserve these and the
identities directory as part of a full backup.

Hub schema 7 adds `project_revisions` and `project_worker_presence` on
SQLite and PostgreSQL. Each project version references one immutable
trigger revision and records the granted environment, daemon, workspace,
absolute directory, provider and workflow name. The authored files are
stored by path; file ordering does not affect identity. A run retains its
original version and selected worker across later edits. Presence records
the last authenticated poll by a connector that checks directory bindings;
a legacy poll clears that evidence. This table does not confer authority.
Back up the Hub database before upgrading and retain the operator grants
file separately. Restore both together when rolling back to an older Hub.

Hub schema 8 adds temporary `cli_authorizations` rows and permanent
`cli_delegations` links between issuing and delegated organization keys.
Expiry, poll backoff and the approval decision persist across server restarts.
Exactly one poll can issue a credential; a lost reply cannot be replayed.
Expired requests are pruned at the next login start. Delegation links remain
available for revocation after the login request has expired.

Hub schema 9 adds `worker_enrollments` with a SHA-256 verifier, issuing key
ID and deadline. The organization comes from the issuing key. Redemption
rechecks revocation and expiry under the writer lock, then deletes the grant
and creates the worker in one transaction. Failures roll back both writes.
The next issuance prunes expired entries. Up to 100 live grants per
organization may be outstanding.

Hub schema 10 adds `worker_grant_revisions`. Existing workers start at
revision zero without rewriting their workspace grants. A changed grant
increments the revision, clears project presence and interrupts assigned
jobs outside the new set. Those writes and one-time token consumption
share a single transaction. A stale revision rolls them all back.

Hub schema 11 adds `run_idle` for jobs with explicit idle limits. Existing
jobs have no rows. The timeout, optional idle deadline and last observed
turn cursor are persisted separately from the worker lease. The first
claim starts the deadline and an active observation clears it. Terminal
transitions remove timer rows while retaining run history. Both database
engines install the table and index in the schema migration transaction.

Hub schema 12 adds `project_workflows` and `project_run_workflows`.
The project version remains the unit of installation. Each workflow
stores its compiled prompt, agent and environment binding for that
version. Each accepted project run points to exactly one workflow.
The migration copies existing single-workflow revisions and links their
original run IDs without dispatching, renumbering or rewriting receipts.
History and lease checks resolve the run's binding, not the latest version.

Hub schema 13 stores finite environment and agent selectors in
`project_workflow_routing`, keyed by project revision and workflow. The
matching `project_run_routing` row records the aliases selected at admission.
The two tables follow the schema 12 workflow backfill in the SQLite and
PostgreSQL migration transaction. Static workflows use their existing
binding and need no additional rows. A routed job with an incomplete
binding fails closed; subsequent grant checks resolve the selected aliases
against their original revision and current operator permissions.

Hub schema 14 adds `project_sequences` for compiled ordered steps. A
`project_run_sequences` row holds the current position, expected count and
workflow deadline. Each `project_run_steps` row pins one job UUID, worker,
workspace, binding and run specification. A unique partial index permits
at most one active step per run. Completion stores a report fingerprint,
retires the old lease, resets idle state and enables the next eligible
step in the same transaction. Missing successor data rolls the transaction
back. A new deployment cannot redirect existing jobs. Single-step revisions
and receipts need no backfill.

Hub schema 15 adds optional private output contracts, validated result JSON
and staged prompt parts to `project_run_steps`. These are NULL on existing
jobs. The sequence row tracks cumulative prompt bytes. A declared single
producer uses the job protocol too; legacy one-step jobs keep their
original IDs. The completion transaction records the supplied report's
fingerprint even for a nonconforming result. Only validated output is
stored for later interpolation. The public activity details never contain
step results. The next prompt resolves against successful earlier jobs in
this run, never a redeployed workflow or another run's output.

Hub schema 16 adds nullable `condition_source` to each step and
`resolved_inputs` to the run sequence. Old sequences do not need either
column populated. A guarded run pins its typed inputs, including defaults,
and reads its original request from the receipt. Evaluation, skipping,
enabling at most one job and completing a run with no more work use one
transaction. Skipped jobs have no result, completion fingerprint or lease.
Older readers must refuse this schema: ignoring a guard could run a job.

Hub schema 17 adds `project_step_candidates` for waiting jobs that select
destinations from previous outputs. Each candidate environment records
its worker ID and workspace. The pending specification carries the
declarations and exact reachable pairs. On selection Hub writes the
resolved binding, worker and ordinary specification before activating the
job, in the same transaction. Existing fixed specifications remain valid.

Hub schema 18 pins optional named expressions in
`project_run_sequences.value_sources`. The run's original input values,
receipt and earlier accepted outputs supply the evaluation context. The
last successful transition writes the complete typed `final_values` object
in the same transaction. A failed or incomplete sequence has no final
projection. This data is private and does not enter the activity APIs.

Hub schema 19 adds nullable `execution_verifier` and `execution_deadline_ms`
to `project_run_steps`. Existing jobs gain no authority. An opt-in claim
stores a verifier for a new random bearer, separate from the lease, and
the job deadline. A replacement claim rotates or clears it. A terminal
worker report also clears it. A successful tool call keeps the verifier
for exact receipt replay until the original deadline. Its fingerprint,
audit entry and successor transition commit together. Neither the raw
bearer nor private result data belongs in activity or connector journals.

For graphical Git creation the operation row binds a workspace ID to the
normalized request before touching Git. Its phase changes from reserved to
created in the transaction publishing the workspace and its metadata. A
host-only journal under worktrees records the checkout and setup outcome.
Retry with the same key to reconcile; do not delete the checkout on error.
Only the registered checkout is a file and index root. The parent journal
and sibling directories are private.

For scheduled Git runs, the invocation key binds source workspace, name,
isolation and retention before Git starts. A local run cannot reuse a Git
reservation. The Git journal and the SQLite operation share a workspace ID.
Successful publication creates the descriptor and its scheduled ownership
row in one transaction. Replaying a published reservation validates the
checkout identity and leaves later title, archive and settlement changes
intact. An interrupted Git action is not silently restarted.
