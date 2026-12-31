CREATE TABLE capability_packages (
    id TEXT PRIMARY KEY,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    trust TEXT NOT NULL,
    scope TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    digest TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    installed_at TEXT NOT NULL,
    UNIQUE(id,version)
) STRICT;
CREATE INDEX capability_packages_enabled ON capability_packages(enabled, id);
UPDATE host SET min_reader=42;
PRAGMA user_version=42;
