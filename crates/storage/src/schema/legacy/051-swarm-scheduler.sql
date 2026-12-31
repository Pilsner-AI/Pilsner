ALTER TABLE swarm_nodes ADD COLUMN prompt TEXT;
ALTER TABLE swarm_nodes ADD COLUMN reserved_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE swarm_attempts ADD COLUMN worker_id TEXT;
ALTER TABLE swarm_attempts ADD COLUMN reserved_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE swarm_attempts ADD COLUMN retryable INTEGER NOT NULL DEFAULT 0;
ALTER TABLE swarm_attempts ADD COLUMN handoff_actor_id TEXT;
ALTER TABLE swarm_attempts ADD COLUMN override_actor_id TEXT;
ALTER TABLE swarm_approvals ADD COLUMN attempt_id TEXT REFERENCES swarm_attempts(id);
ALTER TABLE swarm_evaluations ADD COLUMN attempt_id TEXT REFERENCES swarm_attempts(id);
ALTER TABLE swarm_artifacts ADD COLUMN attempt_id TEXT REFERENCES swarm_attempts(id);
ALTER TABLE swarm_artifacts ADD COLUMN content TEXT;

CREATE TABLE swarm_schedules (
    run_id TEXT PRIMARY KEY REFERENCES swarm_runs(id) ON DELETE CASCADE,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    policy_revision INTEGER NOT NULL,
    definition_json TEXT NOT NULL,
    policy_json TEXT NOT NULL,
    deadline_epoch INTEGER NOT NULL,
    UNIQUE(swarm_id, actor_id, request_id)
) STRICT;
CREATE TABLE swarm_approval_votes (
    approval_id TEXT NOT NULL REFERENCES swarm_approvals(id) ON DELETE CASCADE,
    actor_id TEXT NOT NULL,
    role TEXT NOT NULL,
    approve INTEGER NOT NULL CHECK(approve IN (0,1)),
    reason TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(approval_id,actor_id)
) STRICT;
CREATE TABLE swarm_command_receipts (
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    actor TEXT NOT NULL,
    key TEXT NOT NULL,
    digest TEXT NOT NULL,
    response TEXT NOT NULL,
    PRIMARY KEY(swarm_id,actor,key)
) STRICT;
CREATE UNIQUE INDEX swarm_approval_attempt ON swarm_approvals(attempt_id);
CREATE UNIQUE INDEX swarm_evaluation_attempt_rubric ON swarm_evaluations(attempt_id,rubric);
CREATE UNIQUE INDEX swarm_artifact_attempt_kind ON swarm_artifacts(attempt_id,kind);

-- Legacy runs lack a trusted claim and frozen policy. Preserve their history.
UPDATE swarm_attempts SET status='canceled',finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
    WHERE status IN ('queued','running');
UPDATE swarm_approvals SET status='canceled' WHERE status='pending';
UPDATE swarm_runs SET status='canceled', revision=revision+1, active_children=0,
    finished_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
    WHERE status IN ('queued','running','paused');
CREATE UNIQUE INDEX swarm_one_active_run ON swarm_runs(swarm_id)
    WHERE status IN ('queued','running','paused');
UPDATE host SET min_reader=51;
PRAGMA user_version=51;
