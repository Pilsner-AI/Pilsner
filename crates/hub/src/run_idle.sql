CREATE TABLE IF NOT EXISTS run_idle (
    run_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    timeout_ms BIGINT NOT NULL CHECK (timeout_ms BETWEEN 1 AND 86400000),
    idle_until_ms BIGINT,
    last_sequence BIGINT CHECK (last_sequence >= 0)
);
CREATE INDEX IF NOT EXISTS run_idle_due ON run_idle(idle_until_ms)
    WHERE idle_until_ms IS NOT NULL;
