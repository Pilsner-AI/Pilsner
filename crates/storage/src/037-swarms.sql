CREATE TABLE swarms (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL,
    title TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    policy_json TEXT NOT NULL,
    evaluator_required INTEGER NOT NULL DEFAULT 0 CHECK(evaluator_required IN (0,1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_nodes (
    id TEXT NOT NULL,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    risk_class TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    max_attempts INTEGER NOT NULL,
    agent_id TEXT,
    host_id TEXT,
    required_artifacts_json TEXT NOT NULL,
    PRIMARY KEY(swarm_id, id)
) STRICT;

CREATE TABLE swarm_runs (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    spent_seconds INTEGER NOT NULL DEFAULT 0,
    spent_cents INTEGER NOT NULL DEFAULT 0,
    active_children INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_artifacts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    node_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    digest TEXT NOT NULL,
    provenance TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE swarm_audit (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL,
    run_id TEXT,
    action TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    detail_json TEXT NOT NULL,
    at TEXT NOT NULL
) STRICT;

CREATE INDEX swarm_runs_status ON swarm_runs(swarm_id, status, created_at);
CREATE INDEX swarm_artifacts_run ON swarm_artifacts(run_id, created_at);
CREATE INDEX swarm_audit_scope ON swarm_audit(swarm_id, at);

UPDATE host SET min_reader=37;
PRAGMA user_version=37;
