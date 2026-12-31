-- Live permission requests remain runtime-owned and override manual read state.
ALTER TABLE agents ADD COLUMN attention_reason TEXT
    CHECK (attention_reason IS NULL OR attention_reason IN ('finished','error'));
ALTER TABLE agents ADD COLUMN attention_at TEXT
    CHECK ((attention_at IS NULL) = (attention_reason IS NULL));
CREATE INDEX agent_attention_by_workspace ON agents(workspace_id, id)
    WHERE attention_reason IS NOT NULL AND archived=0 AND internal=0;
CREATE TRIGGER agent_attention_on_turn AFTER UPDATE OF status ON agents
    WHEN NEW.attention_reason IS NOT NULL AND NEW.status IN ('running','initializing')
BEGIN
    UPDATE agents SET attention_reason=NULL, attention_at=NULL WHERE id=NEW.id;
END;
UPDATE host SET min_reader=20;
PRAGMA user_version=20;
