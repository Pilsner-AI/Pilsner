-- Keep launch values out of public agent records and directory projections.
CREATE TABLE agent_environment (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND octet_length(settings) <= 65536)
);
UPDATE host SET min_reader=23;
PRAGMA user_version=23;
