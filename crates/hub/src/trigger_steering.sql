CREATE TABLE IF NOT EXISTS trigger_steers (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    parent TEXT NOT NULL REFERENCES runs(id)
);
CREATE INDEX IF NOT EXISTS trigger_steers_parent ON trigger_steers(parent);
