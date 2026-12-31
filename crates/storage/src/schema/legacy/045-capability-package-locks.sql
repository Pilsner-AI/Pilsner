CREATE TABLE capability_package_locks (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    package_id TEXT NOT NULL,
    version TEXT NOT NULL,
    package_scope TEXT NOT NULL,
    package_workspace_id TEXT,
    digest TEXT NOT NULL,
    source TEXT NOT NULL,
    lock_revision INTEGER NOT NULL CHECK(lock_revision > 0),
    locked_at TEXT NOT NULL,
    PRIMARY KEY(workspace_id, package_id)
) STRICT;
CREATE INDEX capability_package_locks_revision ON capability_package_locks(workspace_id, lock_revision);
CREATE TABLE capability_package_lock_heads (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK(revision > 0),
    locked_at TEXT NOT NULL
) STRICT;
UPDATE host SET min_reader=45;
PRAGMA user_version=45;
