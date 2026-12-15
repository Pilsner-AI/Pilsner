ALTER TABLE queue ADD COLUMN provider_switch TEXT
    CHECK(provider_switch IS NULL OR (json_valid(provider_switch)
        AND json_type(provider_switch)='object'
        AND json_type(provider_switch,'$.provider') IS 'text'));
CREATE INDEX timeline_provider_switch ON timeline(agent_id,seq DESC)
    WHERE retired_by IS NULL AND kind='provider_switch';
UPDATE host SET min_reader=13;
PRAGMA user_version=13;
