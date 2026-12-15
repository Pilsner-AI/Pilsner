ALTER TABLE runs ADD COLUMN continue_session INTEGER NOT NULL DEFAULT 0;
ALTER TABLE runs ADD COLUMN resume_agent_id TEXT;
ALTER TABLE runs ADD COLUMN local_agent_id TEXT;
ALTER TABLE runs ADD COLUMN session_available INTEGER NOT NULL DEFAULT 0;
CREATE INDEX runs_trigger_chain ON runs(org,trigger_name,trigger_revision);
PRAGMA user_version = 2;
