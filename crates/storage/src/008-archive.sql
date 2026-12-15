ALTER TABLE agents ADD COLUMN archived_at TEXT;
ALTER TABLE agents ADD COLUMN internal INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agents ADD COLUMN labels TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(labels));
UPDATE agents SET archived_at=updated WHERE archived=1;
CREATE INDEX agent_archives ON agents(workspace_id,archived,archived_at DESC,id);
CREATE INDEX all_agent_archives ON agents(archived,archived_at DESC,id);
PRAGMA user_version=8;
