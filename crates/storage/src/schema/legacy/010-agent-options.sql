ALTER TABLE agents ADD COLUMN provider_options TEXT NOT NULL DEFAULT '{}'
    CHECK(json_valid(provider_options) AND json_type(provider_options)='object');
PRAGMA user_version=10;
