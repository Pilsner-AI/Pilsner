ALTER TABLE agents ADD COLUMN last_usage TEXT
    CHECK(last_usage IS NULL OR (json_valid(last_usage) AND json_type(last_usage)='object'));
CREATE INDEX active_agent_usage ON timeline(agent_id,seq)
    WHERE kind='usage_updated' AND retired_by IS NULL;
PRAGMA user_version=6;
