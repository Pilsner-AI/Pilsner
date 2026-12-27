CREATE TABLE workspace_merge_archives (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    repository TEXT NOT NULL,
    change_number INTEGER NOT NULL CHECK(change_number > 0),
    head_sha TEXT NOT NULL,
    PRIMARY KEY(workspace_id, repository, change_number, head_sha)
) STRICT;
UPDATE host SET min_reader=33;
PRAGMA user_version=33;
