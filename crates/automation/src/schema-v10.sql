-- Fresh automation database at schema 10. Leave legacy upgrade steps unchanged.

CREATE TABLE schedules(
                    id TEXT PRIMARY KEY, spec TEXT NOT NULL, enabled INTEGER NOT NULL,
                    next_at INTEGER, last_run TEXT, last_status TEXT, last_attempt_at INTEGER
                 , created_at INTEGER, updated_at INTEGER, paused_at INTEGER, run_count INTEGER NOT NULL DEFAULT 0, max_runs INTEGER, expires_at INTEGER, heartbeat_generation INTEGER NOT NULL DEFAULT 0, heartbeat_agent TEXT, heartbeat_name TEXT);

CREATE INDEX schedules_next ON schedules(enabled,next_at,id);

CREATE TABLE imported_schedules(
                   host_id TEXT NOT NULL, source_id TEXT NOT NULL, review_key TEXT NOT NULL,
                   schedule_id TEXT NOT NULL UNIQUE, PRIMARY KEY(host_id,source_id)
                 );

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
, experiment_run_id TEXT, swarm_run_id TEXT, swarm_dispatch_token_hash TEXT);

CREATE INDEX schedule_runs_by_job ON schedule_runs(schedule_id,started DESC);

CREATE INDEX schedule_runs_inflight ON schedule_runs(status) WHERE status='started';

CREATE TRIGGER schedule_registered AFTER INSERT ON schedules WHEN NEW.created_at IS NULL BEGIN
    UPDATE schedules SET created_at=unixepoch(),updated_at=unixepoch(),
        paused_at=CASE WHEN NEW.enabled=0 THEN unixepoch() END WHERE id=NEW.id;
END;

CREATE TRIGGER schedule_removed AFTER DELETE ON schedules BEGIN
    DELETE FROM schedule_runs WHERE schedule_id=OLD.id;
END;

CREATE TABLE schedule_edit_receipts(
                    request_key TEXT PRIMARY KEY, digest BLOB NOT NULL
                 );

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

CREATE TABLE hub_swarm_reports(
                    invocation TEXT PRIMARY KEY, request TEXT NOT NULL,
                    created_at INTEGER NOT NULL, retry_at INTEGER NOT NULL);

CREATE INDEX hub_swarm_due ON hub_swarm_reports(retry_at,invocation);

CREATE TABLE hub_workflow_outcomes(
                    invocation TEXT PRIMARY KEY, origin TEXT NOT NULL, worker TEXT NOT NULL,
                    run TEXT NOT NULL, workspace TEXT NOT NULL, local_run TEXT,
                    expires_at INTEGER NOT NULL, notices_ack INTEGER NOT NULL DEFAULT 0);

CREATE INDEX hub_workflow_scope ON hub_workflow_outcomes(origin,worker,invocation);

PRAGMA user_version=10;
