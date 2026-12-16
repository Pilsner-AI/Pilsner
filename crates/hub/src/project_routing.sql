-- The project revision freezes the selector choices and their bindings.
CREATE TABLE IF NOT EXISTS project_workflow_routing (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow)
);

-- A receipt always uses the aliases chosen on first admission.
CREATE TABLE IF NOT EXISTS project_run_routing (
    run_id TEXT PRIMARY KEY REFERENCES project_run_workflows(run_id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    agent TEXT NOT NULL
);
