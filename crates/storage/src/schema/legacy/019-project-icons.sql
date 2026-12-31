-- Keep directory rows small even when many projects have custom images.
ALTER TABLE projects ADD COLUMN custom_icon_revision TEXT;
CREATE TABLE project_icons (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    encoded_image BLOB NOT NULL CHECK(length(encoded_image) BETWEEN 1 AND 524288)
) WITHOUT ROWID;
UPDATE host SET min_reader=19;
PRAGMA user_version=19;
