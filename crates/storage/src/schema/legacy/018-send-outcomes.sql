-- Keep the result of an individual send after its queue row is retired.
-- Existing receipts do not prove that the provider completed the turn.
CREATE TABLE send_outcomes (
    message_id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'completed', 'failed', 'interrupted', 'cancelled', 'withdrawn'
    ))
) WITHOUT ROWID;
CREATE INDEX active_send_outcomes ON send_outcomes(agent_id) WHERE state='running';
UPDATE host SET min_reader=18;
PRAGMA user_version=18;
