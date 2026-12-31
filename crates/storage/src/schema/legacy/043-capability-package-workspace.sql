ALTER TABLE capability_packages ADD COLUMN workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE;
CREATE INDEX capability_packages_workspace ON capability_packages(workspace_id, enabled, id);
UPDATE host SET min_reader=43;
PRAGMA user_version=43;
