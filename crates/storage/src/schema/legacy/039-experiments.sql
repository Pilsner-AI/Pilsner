CREATE TABLE experiments (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL,
    title TEXT NOT NULL,
    objective TEXT NOT NULL,
    hypothesis TEXT NOT NULL,
    baseline_commit TEXT NOT NULL,
    target_host_id TEXT,
    topology TEXT NOT NULL,
    allowed_paths_json TEXT NOT NULL,
    allowed_commands_json TEXT NOT NULL,
    provider_allowlist_json TEXT NOT NULL,
    budget_json TEXT NOT NULL,
    evaluator_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_runs (
    id TEXT PRIMARY KEY,
    experiment_id TEXT NOT NULL REFERENCES experiments(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    baseline_commit TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    spent_seconds INTEGER NOT NULL DEFAULT 0,
    spent_cents INTEGER NOT NULL DEFAULT 0,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    candidate_revision TEXT,
    metric_value TEXT,
    decision TEXT,
    failure_reason TEXT,
    started_at TEXT,
    finished_at TEXT,
    UNIQUE(run_id, attempt)
) STRICT;

CREATE TABLE experiment_metrics (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt_id TEXT NOT NULL REFERENCES experiment_attempts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value TEXT NOT NULL,
    direction TEXT NOT NULL,
    evaluator_version TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_artifacts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    attempt_id TEXT REFERENCES experiment_attempts(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    digest TEXT NOT NULL,
    provenance TEXT NOT NULL,
    created_at TEXT NOT NULL
) STRICT;

CREATE TABLE experiment_decisions (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES experiment_runs(id) ON DELETE CASCADE,
    decision TEXT NOT NULL,
    reason TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
) STRICT;

CREATE INDEX experiments_workspace ON experiments(workspace_id, updated_at DESC, id);
CREATE INDEX experiment_runs_experiment ON experiment_runs(experiment_id, created_at DESC, id);
CREATE INDEX experiment_attempts_run ON experiment_attempts(run_id, attempt);
CREATE INDEX experiment_metrics_run ON experiment_metrics(run_id, created_at);
CREATE INDEX experiment_artifacts_run ON experiment_artifacts(run_id, created_at);

UPDATE host SET min_reader=39;
PRAGMA user_version=39;

ALTER TABLE swarm_nodes ADD COLUMN experiment_id TEXT;
