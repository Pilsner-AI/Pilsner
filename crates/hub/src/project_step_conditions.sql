-- An older engine must not dispatch a waiting job without its guard.
ALTER TABLE project_run_steps ADD COLUMN condition_source TEXT;
ALTER TABLE project_run_sequences ADD COLUMN resolved_inputs TEXT;
