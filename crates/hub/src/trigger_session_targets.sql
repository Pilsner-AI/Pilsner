CREATE TABLE IF NOT EXISTS trigger_session_targets (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    server_id TEXT NOT NULL
);
