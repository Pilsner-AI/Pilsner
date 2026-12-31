ALTER TABLE swarm_nodes ADD COLUMN topology TEXT NOT NULL DEFAULT 'local';
ALTER TABLE swarm_nodes ADD COLUMN provider TEXT;

CREATE TABLE swarm_policies (
    swarm_id TEXT PRIMARY KEY REFERENCES swarms(id) ON DELETE CASCADE,
    policy_json TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1
) STRICT;

CREATE TABLE swarm_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    failure_reason TEXT,
    started_at TEXT,
    finished_at TEXT,
    UNIQUE(run_id, node_id, attempt)
) STRICT;

CREATE TABLE swarm_approvals (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    risk_class TEXT NOT NULL,
    action TEXT NOT NULL,
    requested_scope TEXT NOT NULL,
    status TEXT NOT NULL,
    actor_id TEXT,
    reason TEXT,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_evaluations (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    rubric TEXT NOT NULL,
    score INTEGER,
    passed INTEGER NOT NULL CHECK(passed IN (0,1)),
    blocking INTEGER NOT NULL CHECK(blocking IN (0,1)),
    reason TEXT,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX swarm_attempts_run ON swarm_attempts(run_id, node_id, attempt);
CREATE INDEX swarm_approvals_pending ON swarm_approvals(status, expires_at);
CREATE INDEX swarm_evaluations_run ON swarm_evaluations(run_id, created_at);

UPDATE host SET min_reader=38;
PRAGMA user_version=38;
