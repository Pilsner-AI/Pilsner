-- Unscoped historical chat runs must never supply a conversation history.
ALTER TABLE runs ADD COLUMN conversation_key TEXT;
UPDATE runs SET continue_session=FALSE,conversation_key='legacy:' || id
    WHERE receipt IN (SELECT id FROM receipts WHERE source IN ('slack.mention','discord.mention'));
CREATE INDEX runs_conversation ON runs(org,trigger_name,trigger_revision,conversation_key,run_order);
