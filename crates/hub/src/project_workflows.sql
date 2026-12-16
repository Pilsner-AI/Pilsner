-- A project revision remains the unit of installation. Each named workflow
-- has a frozen binding; jobs keep that binding even after the next deploy.
CREATE TABLE IF NOT EXISTS project_workflows (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    environment TEXT NOT NULL,
    daemon TEXT NOT NULL,
    workspace TEXT NOT NULL,
    cwd TEXT NOT NULL,
    provider TEXT NOT NULL,
    compiled TEXT NOT NULL,
    PRIMARY KEY(org,project,version,workflow),
    FOREIGN KEY(org,project,version) REFERENCES project_revisions(org,project,version)
);
CREATE TABLE IF NOT EXISTS project_run_workflows (
    run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    workflow TEXT NOT NULL,
    FOREIGN KEY(org,project,version,workflow)
        REFERENCES project_workflows(org,project,version,workflow)
);

-- Before this migration each project revision contained exactly one workflow.
INSERT INTO project_workflows(org,project,version,workflow,environment,daemon,workspace,cwd,provider,compiled)
SELECT p.org,p.project,p.version,p.workflow,p.environment,p.daemon,p.workspace,p.cwd,p.provider,t.compiled
FROM project_revisions p JOIN trigger_revisions t
    ON t.org=p.org AND t.name=p.runtime_name AND t.version=p.version
WHERE TRUE ON CONFLICT(org,project,version,workflow) DO NOTHING;

INSERT INTO project_run_workflows(run_id,org,project,version,workflow)
SELECT r.id,p.org,p.project,p.version,p.workflow
FROM runs r JOIN project_revisions p
    ON p.org=r.org AND p.runtime_name=r.trigger_name AND p.version=r.trigger_revision
WHERE TRUE ON CONFLICT(run_id) DO NOTHING;
