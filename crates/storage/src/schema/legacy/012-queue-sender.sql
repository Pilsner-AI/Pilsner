ALTER TABLE queue ADD COLUMN sender TEXT
    CHECK(sender IS NULL OR (json_valid(sender) AND json_type(sender)='object'
        AND json_extract(sender,'$.kind') IS 'agent_message'
        AND json_type(sender,'$.agentId') IS 'text'));
UPDATE host SET min_reader=12;
PRAGMA user_version=12;
