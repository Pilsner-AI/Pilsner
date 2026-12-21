-- The host evaluates these rules; never forward them as provider options.
CREATE TABLE agent_tool_policy (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND octet_length(settings) <= 196608)
);
UPDATE host SET min_reader=28;
PRAGMA user_version=28;
