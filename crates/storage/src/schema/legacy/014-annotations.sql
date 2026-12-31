ALTER TABLE agents ADD COLUMN metadata TEXT NOT NULL DEFAULT '{}'
    CHECK(json_valid(metadata) AND json_type(metadata)='object');
CREATE TABLE workspace_labels (
    key TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL
);
CREATE TABLE workspace_label_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL CHECK(json_valid(data))
);
UPDATE host SET min_reader=14;
PRAGMA user_version=14;
