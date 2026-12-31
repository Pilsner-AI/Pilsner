-- Private provider session MCP configuration; never include it in directory projections.
CREATE TABLE agent_mcp_servers (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings) AND json_type(settings)='object' AND octet_length(settings) <= 131072)
);
UPDATE host SET min_reader=29;
PRAGMA user_version=29;
