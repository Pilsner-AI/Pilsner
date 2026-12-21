-- A claim replaces this capability with the lease. Only the worker receives the bearer.
ALTER TABLE project_run_steps ADD COLUMN execution_verifier BYTEA;
ALTER TABLE project_run_steps ADD COLUMN execution_deadline_ms BIGINT;
