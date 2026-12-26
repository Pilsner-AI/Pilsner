-- A session belongs to exactly one project step and survives a replacement lease.
ALTER TABLE project_run_steps ADD COLUMN capability_session_id TEXT;
ALTER TABLE project_run_steps ADD COLUMN capability_scope TEXT CHECK(capability_scope IN ('execution','session'));
CREATE UNIQUE INDEX project_step_capability_sessions ON project_run_steps(capability_session_id)
    WHERE capability_session_id IS NOT NULL;
