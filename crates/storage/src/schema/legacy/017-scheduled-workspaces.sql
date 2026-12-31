-- Each schedule invocation can settle only its own initial prompt.
CREATE TABLE scheduled_workspaces (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL REFERENCES workspaces(id),
    run_key TEXT NOT NULL UNIQUE,
    agent_id TEXT REFERENCES agents(id),
    message_id TEXT,
    archive_on_finish INTEGER NOT NULL CHECK(archive_on_finish IN (0,1)),
    settled INTEGER NOT NULL DEFAULT 0 CHECK(settled IN (0,1)),
    CHECK(workspace_id <> source_id),
    CHECK((agent_id IS NULL) = (message_id IS NULL))
);
UPDATE host SET min_reader=17;
PRAGMA user_version=17;
