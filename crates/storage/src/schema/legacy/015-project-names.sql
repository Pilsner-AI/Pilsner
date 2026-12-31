ALTER TABLE projects ADD COLUMN custom_name TEXT;
CREATE INDEX active_project_workspaces ON workspaces(project_id,id) WHERE archived=0;

-- A saved archive head contains the project name, even when every workspace is hidden.
CREATE TRIGGER archived_project_renamed AFTER UPDATE OF custom_name ON projects
WHEN OLD.custom_name IS NOT NEW.custom_name AND EXISTS(
    SELECT 1 FROM workspaces WHERE project_id=NEW.id AND archived=1
) BEGIN
    UPDATE host SET workspace_archive_revision=workspace_archive_revision+1;
END;
UPDATE host SET min_reader=15;
PRAGMA user_version=15;
