-- The connector identity must not follow a later enrollment under the same name.
CREATE TABLE project_step_candidates (
    job_id TEXT NOT NULL REFERENCES project_run_steps(job_id) ON DELETE CASCADE,
    environment TEXT NOT NULL,
    worker TEXT NOT NULL REFERENCES workers(id),
    workspace TEXT NOT NULL,
    PRIMARY KEY(job_id, environment)
);
CREATE INDEX project_step_candidates_by_worker ON project_step_candidates(worker,workspace,job_id);
