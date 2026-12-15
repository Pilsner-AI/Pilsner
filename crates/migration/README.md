# Paseo host import

Stop the Paseo daemon before importing. Pass its home directory and a new
Pilsner database filename in an existing directory outside the Paseo home.
Preview builds and checks the same data in memory, without publishing a file.
Import publishes an independently verified SQLite file without overwriting an
existing file. The importer copies only the recognized registries, agent
records, and database/WAL into a private temporary directory. It checks their
identity and modification metadata before and after copying. Separate Paseo
JSON files and SQLite commits do not share a transaction; quiesce the source
for a consistent import.

The import recognizes both pinned versions in [upstream.md](../../docs/upstream.md).
It preserves host, project, workspace, and agent IDs, recorded worktree paths
and refs, agent ancestry on the same host, active root timeline rows, and
queued prompts in source order. It does not access any recorded working
directory or worktree. Missing workspace references are created as archived
records. Pilsner cannot store two project IDs for the same root, so the importer
stops and publishes nothing if it encounters that conflict. Provider session
IDs are kept as inert metadata; Pilsner starts a new session if an imported
agent receives new work.

Imported prompts, including ones Paseo may already have started delivering,
are held in the database with dispatch state `imported`. They do not enter
Pilsner's normal pending queue and sending a new prompt does not release them.
Their original IDs, order, state, and raw text remain in
`paseo_import_queue_metadata`. Review and explicitly resubmit any prompt you
want to run. The report lists unsupported categories, including provider-owned
history, attachments, preferences, automation and secrets.

Stop Pilsner before rollback. Rollback recognizes the import markers and
parks the database in a private sibling directory. It leaves the original
Paseo installation intact and refuses a database with SQLite sidecars.
