ALTER TABLE experiments ADD COLUMN sweep_json TEXT
    CHECK(sweep_json IS NULL OR json_valid(sweep_json));
ALTER TABLE experiment_attempts ADD COLUMN sweep_result_json TEXT
    CHECK(sweep_result_json IS NULL OR json_valid(sweep_result_json));

UPDATE host SET min_reader=52;
PRAGMA user_version=52;
