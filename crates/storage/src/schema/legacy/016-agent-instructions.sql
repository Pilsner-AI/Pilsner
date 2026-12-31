-- Launch instructions are private. Keep them out of directory queries and
-- bind them to the original provider profile, even if a switch is requested.
CREATE TABLE agent_instructions (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    instructions TEXT NOT NULL CHECK(octet_length(instructions) BETWEEN 1 AND 32768)
);
UPDATE host SET min_reader=16;
PRAGMA user_version=16;
