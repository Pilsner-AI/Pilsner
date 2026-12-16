-- Project revisions share the run and receipt journals with organization
-- triggers. They require a specific worker and a current operator grant.
CREATE TABLE IF NOT EXISTS project_revisions (
    org TEXT NOT NULL,
    project TEXT NOT NULL,
    version BIGINT NOT NULL,
    runtime_name TEXT NOT NULL,
    workflow TEXT NOT NULL,
    environment TEXT NOT NULL,
    daemon TEXT NOT NULL,
    workspace TEXT NOT NULL,
    cwd TEXT NOT NULL,
    provider TEXT NOT NULL,
    PRIMARY KEY(org, project, version),
    UNIQUE(org, runtime_name, version),
    FOREIGN KEY(org, runtime_name, version) REFERENCES trigger_revisions(org, name, version)
);
CREATE TABLE IF NOT EXISTS project_worker_presence (
    worker TEXT PRIMARY KEY REFERENCES workers(id),
    last_poll_ms BIGINT NOT NULL
);
