-- v14 jobs predate contracts: their optional material remains NULL.
ALTER TABLE project_run_steps ADD COLUMN output_schema TEXT;
ALTER TABLE project_run_steps ADD COLUMN output_json TEXT;
ALTER TABLE project_run_steps ADD COLUMN deferred_prompt TEXT;
ALTER TABLE project_run_sequences ADD COLUMN prompt_bytes BIGINT NOT NULL DEFAULT 0
    CHECK(prompt_bytes BETWEEN 0 AND 524288);
