ALTER TABLE workspaces ADD COLUMN archived_at TEXT;
ALTER TABLE workspaces ADD COLUMN agent_archive_revision INTEGER NOT NULL DEFAULT 1;
ALTER TABLE host ADD COLUMN workspace_archive_revision INTEGER NOT NULL DEFAULT 1;

-- The first host schema only saved the boolean. Keep imported dates verbatim.
-- Sort undated legacy rows last, with their ID breaking ties.
UPDATE workspaces SET archived_at=coalesce(nullif(json_extract(metadata,'$.archivedAt'),''),'1970-01-01T00:00:00.000Z')
WHERE archived=1;
CREATE INDEX workspace_archive_order ON workspaces(archived_at DESC,id) WHERE archived=1;
CREATE INDEX workspace_archive_kind ON workspaces(background,archived_at DESC,id) WHERE archived=1;
CREATE INDEX archive_last_prompt ON timeline(agent_id,seq DESC,at)
WHERE retired_by IS NULL AND kind='user_message';

-- Revisions change in the same transaction as visibility. They are independent:
-- hiding a workspace does not archive all its individual conversations.
CREATE TRIGGER workspace_archive_changed AFTER UPDATE OF archived ON workspaces
WHEN OLD.archived != NEW.archived BEGIN
    UPDATE host SET workspace_archive_revision=workspace_archive_revision+1;
END;
CREATE TRIGGER agent_archive_changed AFTER UPDATE OF archived ON agents
WHEN OLD.archived != NEW.archived BEGIN
    UPDATE workspaces SET agent_archive_revision=agent_archive_revision+1 WHERE id=NEW.workspace_id;
END;
PRAGMA user_version=9;
