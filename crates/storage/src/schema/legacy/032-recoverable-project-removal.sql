ALTER TABLE projects ADD COLUMN archived_registration INTEGER NOT NULL DEFAULT 0;
UPDATE host SET min_reader=32;
PRAGMA user_version=32;
