ALTER TABLE schedules ADD COLUMN heartbeat_generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN heartbeat_agent TEXT;
ALTER TABLE schedules ADD COLUMN heartbeat_name TEXT;

-- Project metadata at write time so reads do not fetch or parse the prompt.
UPDATE schedules SET heartbeat_agent=json_extract(spec,'$.target.id'),
    heartbeat_name=json_extract(spec,'$.name')
WHERE json_extract(spec,'$.target.kind')='agent';

CREATE TRIGGER heartbeat_registered AFTER INSERT ON schedules
WHEN json_extract(NEW.spec,'$.target.kind')='agent'
BEGIN
    UPDATE schedules SET heartbeat_agent=json_extract(NEW.spec,'$.target.id'),
        heartbeat_name=json_extract(NEW.spec,'$.name') WHERE id=NEW.id;
END;

CREATE TRIGGER heartbeat_spec_changed AFTER UPDATE OF spec ON schedules
WHEN NEW.spec IS NOT OLD.spec
BEGIN
    UPDATE schedules SET
        heartbeat_agent=CASE WHEN json_extract(NEW.spec,'$.target.kind')='agent'
            THEN json_extract(NEW.spec,'$.target.id') END,
        heartbeat_name=CASE WHEN json_extract(NEW.spec,'$.target.kind')='agent'
            THEN json_extract(NEW.spec,'$.name') END
    WHERE id=NEW.id;
END;

-- Advancing the next dispatch or recording an invocation does not change its activation.
CREATE TRIGGER heartbeat_changed
AFTER UPDATE OF spec,enabled,paused_at,max_runs,expires_at ON schedules
WHEN NEW.heartbeat_generation=OLD.heartbeat_generation
 AND (NEW.spec IS NOT OLD.spec OR NEW.enabled IS NOT OLD.enabled
      OR NEW.paused_at IS NOT OLD.paused_at OR NEW.max_runs IS NOT OLD.max_runs
      OR NEW.expires_at IS NOT OLD.expires_at)
BEGIN
    UPDATE schedules SET heartbeat_generation=OLD.heartbeat_generation+1 WHERE id=NEW.id;
END;

CREATE INDEX active_heartbeat_directory ON schedules(
    created_at,id,heartbeat_agent,heartbeat_name,heartbeat_generation,expires_at,max_runs,run_count
) WHERE enabled=1 AND next_at IS NOT NULL AND paused_at IS NULL AND heartbeat_agent IS NOT NULL;

PRAGMA user_version=5;
