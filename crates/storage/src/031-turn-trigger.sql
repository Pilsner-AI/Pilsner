ALTER TABLE queue ADD COLUMN turn_trigger TEXT CHECK(turn_trigger IS NULL OR json_valid(turn_trigger));
UPDATE host SET min_reader=31;
PRAGMA user_version=31;
