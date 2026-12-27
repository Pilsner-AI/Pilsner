CREATE TABLE IF NOT EXISTS trigger_implicit_replies (
    run_id TEXT PRIMARY KEY REFERENCES trigger_outputs(run_id)
);
