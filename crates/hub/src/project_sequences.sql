-- Existing single-step definitions and runs keep their original IDs.
CREATE TABLE IF NOT EXISTS project_sequences (
    org TEXT NOT NULL, project TEXT NOT NULL, version BIGINT NOT NULL, workflow TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS project_run_sequences (
    run_id TEXT PRIMARY KEY REFERENCES project_run_workflows(run_id) ON DELETE CASCADE,
    step_count BIGINT NOT NULL CHECK(step_count BETWEEN 1 AND 16),
    position BIGINT NOT NULL CHECK(position >= 0 AND position < step_count),
    deadline_ms BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS project_run_steps (
    job_id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES project_run_sequences(run_id) ON DELETE CASCADE,
    position BIGINT NOT NULL CHECK(position BETWEEN 0 AND 15),
    step_name TEXT NOT NULL,
    worker TEXT NOT NULL REFERENCES workers(id),
    workspace TEXT NOT NULL,
    binding TEXT NOT NULL,
    spec TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('waiting','active','succeeded','failed','timed_out','interrupted','skipped')),
    completion TEXT,
    UNIQUE(run_id,position),
    UNIQUE(run_id,step_name)
);
CREATE INDEX IF NOT EXISTS project_open_step_grants ON project_run_steps(worker,workspace,run_id)
    WHERE state IN ('active','waiting');
CREATE UNIQUE INDEX IF NOT EXISTS project_active_step ON project_run_steps(run_id)
    WHERE state='active';
