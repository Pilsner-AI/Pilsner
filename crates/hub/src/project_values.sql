-- Legacy sequences have no definitions or final value projection.
ALTER TABLE project_run_sequences ADD COLUMN value_sources TEXT;
ALTER TABLE project_run_sequences ADD COLUMN final_values TEXT;
