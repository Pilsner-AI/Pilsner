ALTER TABLE projects ADD COLUMN archived_registration INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version=32;
