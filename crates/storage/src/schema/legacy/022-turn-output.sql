-- A queued constraint belongs to one turn, never to a reusable session.
ALTER TABLE queue ADD COLUMN output_schema TEXT;
-- Reconstruct the answer from the original timeline rather than duplicating it.
CREATE TABLE run_output_turn (
    agent_id TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    start_seq INTEGER NOT NULL,
    end_seq INTEGER
) WITHOUT ROWID;
UPDATE host SET min_reader=22;
PRAGMA user_version=22;
