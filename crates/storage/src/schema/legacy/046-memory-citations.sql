ALTER TABLE memory_records ADD COLUMN citations_json TEXT NOT NULL DEFAULT '[]';
UPDATE host SET min_reader=46;
PRAGMA user_version=46;
