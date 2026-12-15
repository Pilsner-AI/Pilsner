ALTER TABLE schedules ADD COLUMN created_at INTEGER;
ALTER TABLE schedules ADD COLUMN updated_at INTEGER;
ALTER TABLE schedules ADD COLUMN paused_at INTEGER;
ALTER TABLE schedules ADD COLUMN run_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE schedules ADD COLUMN max_runs INTEGER;
ALTER TABLE schedules ADD COLUMN expires_at INTEGER;
UPDATE schedules SET created_at=coalesce(last_attempt_at,unixepoch()),
    updated_at=coalesce(last_attempt_at,unixepoch()),
    paused_at=CASE WHEN enabled=0 THEN coalesce(last_attempt_at,unixepoch()) END,
    run_count=CASE WHEN last_run IS NOT NULL THEN 1 ELSE 0 END;
CREATE TABLE schedule_receipts(
    request_key TEXT PRIMARY KEY,
    digest BLOB NOT NULL,
    schedule_id TEXT NOT NULL
);
CREATE TABLE schedule_runs(
    invocation TEXT PRIMARY KEY,
    schedule_id TEXT NOT NULL,
    scheduled_for INTEGER NOT NULL,
    started INTEGER NOT NULL,
    ended INTEGER,
    status TEXT NOT NULL,
    agent_id TEXT,
    workspace_id TEXT
);
CREATE INDEX schedule_runs_by_job ON schedule_runs(schedule_id,started DESC);
CREATE INDEX schedule_runs_inflight ON schedule_runs(status) WHERE status='started';
INSERT INTO schedule_runs(invocation,schedule_id,scheduled_for,started,status)
    SELECT last_run,id,last_attempt_at,last_attempt_at,coalesce(last_status,'unknown')
    FROM schedules WHERE last_run IS NOT NULL AND last_attempt_at IS NOT NULL;
CREATE TRIGGER schedule_registered AFTER INSERT ON schedules WHEN NEW.created_at IS NULL BEGIN
    UPDATE schedules SET created_at=unixepoch(),updated_at=unixepoch(),
        paused_at=CASE WHEN NEW.enabled=0 THEN unixepoch() END WHERE id=NEW.id;
END;
CREATE TRIGGER schedule_removed AFTER DELETE ON schedules BEGIN
    DELETE FROM schedule_runs WHERE schedule_id=OLD.id;
END;
PRAGMA user_version=3;
