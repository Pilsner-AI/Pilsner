ALTER TABLE agents ADD COLUMN queue_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE queue ADD COLUMN enqueued_at TEXT;
UPDATE queue SET enqueued_at=(SELECT updated FROM agents WHERE agents.id=queue.agent_id);
UPDATE agents SET queue_revision=1 WHERE EXISTS (
  SELECT 1 FROM queue WHERE queue.agent_id=agents.id AND dispatch='pending'
);

CREATE TRIGGER queue_admitted AFTER INSERT ON queue WHEN NEW.dispatch='pending' BEGIN
  UPDATE queue SET enqueued_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=NEW.id;
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=NEW.agent_id;
END;
CREATE TRIGGER queue_mutated AFTER UPDATE OF prompt,held,dispatch,ordinal ON queue
WHEN OLD.dispatch IN ('pending','steering') OR NEW.dispatch IN ('pending','steering') BEGIN
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=NEW.agent_id;
END;
CREATE TRIGGER queue_retired AFTER DELETE ON queue WHEN OLD.dispatch IN ('pending','steering') BEGIN
  UPDATE agents SET queue_revision=queue_revision+1 WHERE id=OLD.agent_id;
END;
PRAGMA user_version=4;
