-- Older hosts accidentally made id the primary key, which prevented more than
-- one version of a package from being installed. Rebuild the table with the
-- declared (id, version) identity before enabling lockfile resolution.
DROP INDEX IF EXISTS capability_packages_enabled;
DROP INDEX IF EXISTS capability_packages_workspace;
CREATE TABLE capability_packages_v44 (
    package_key TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    trust TEXT NOT NULL,
    scope TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    digest TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    installed_at TEXT NOT NULL,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    signature TEXT,
    signer TEXT,
    UNIQUE(id, version, scope, workspace_id)
) STRICT;
INSERT INTO capability_packages_v44
    (package_key,id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,signature,signer)
    SELECT id || '@' || version || ':' || scope || ':' || COALESCE(workspace_id, ''), id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,NULL,NULL
    FROM capability_packages;
DROP TABLE capability_packages;
ALTER TABLE capability_packages_v44 RENAME TO capability_packages;
CREATE INDEX capability_packages_enabled ON capability_packages(enabled, id);
CREATE INDEX capability_packages_workspace ON capability_packages(workspace_id, enabled, id);
CREATE UNIQUE INDEX capability_packages_identity ON capability_packages(id, version, scope, COALESCE(workspace_id, ''));
UPDATE host SET min_reader=44;
PRAGMA user_version=44;
