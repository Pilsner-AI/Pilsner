# Paseo host import

Stop the Paseo daemon before importing. Pass its home and a database filename
in an existing directory outside the Paseo home. Preview builds and verifies
the same data without publishing a file. The importer snapshots the known
files into a private temporary directory, checks their identity and modification
metadata before and after copying, and fingerprints their ordered paths and
bytes. Separate JSON and SQLite commits do not share a transaction; quiesce the
source for a consistent cut. A byte-identical reimport returns the stored
receipt without changing the destination, even if Pilsner has added local
data there. It refuses a different snapshot or an unrelated destination.
Database checkpoints can change the snapshot fingerprint without changing
the logical records.

The import recognizes both pinned releases in `docs/upstream.md`. It
preserves host, project, workspace and agent IDs, recorded worktree placement,
local ancestry, active root timeline rows, and queued prompts in source order.
It does not access recorded working directories or worktrees. Missing workspace
references become archived records. Duplicate project roots stop the import
because the target requires unique project roots.

Codex and Claude UUIDs and OpenCode session identifiers can be carried
directly when the source persistence provider, session ID and native handle
agree and any runtime identity matches. The importer does not check whether
native history still exists; an explicit new prompt may resume that session
only if the same provider state is available. No provider launches during
import or startup. File-based Pi and Oh My Pi handles, custom ACP handles,
and mismatched or unverified handles are not attached to runtime sessions.

Queued prompts, including ones Paseo might already have delivered, use held
dispatch state `imported` and never enter Pilsner's actionable queue. Their
full source columns, raw JSON and recipient sequence counters remain in
`paseo_import_queue_metadata` and `paseo_import_queue_recipients`, even for
missing agents. These tables hold conversation data; keep the database
private. Attachment files and provider runtime data are not copied. Explicitly
resubmit only prompts you intend to run.

Supported agent modes are stored on the imported agent. Reviewable host
settings are available through `pilsner import paseo --configuration` or
`pilsner_migration::configuration(path)`:
only loopback listen, built-in provider enabled/disabled flags, and named
models are exported. The importer omits arbitrary commands, environment,
remote settings, permissions and credentials, and does not write a host
configuration file. Schedules retain their cadence, prompt, target and source
status as disabled records in the host database, with no next run. Their
runtime logs, provider options and MCP settings are omitted. The standalone
scheduler only adopts a schedule after an explicit review. See the
[scheduler's import commands](../automation/README.md). An adopted schedule
starts paused.

Stop Pilsner before rollback. Rollback recognizes import markers and parks
the database in a private sibling directory. It refuses databases with
SQLite sidecars. Tests use only disposable fixtures and do not start a
provider.
