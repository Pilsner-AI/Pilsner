CREATE TABLE IF NOT EXISTS trigger_outputs (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    connection TEXT NOT NULL,
    service TEXT,
    target TEXT,
    maximum BIGINT CHECK (maximum >= 0),
    required BOOLEAN NOT NULL,
    capability_root TEXT REFERENCES runs(id),
    finished BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK ((service IS NULL) = (target IS NULL))
);
CREATE TABLE IF NOT EXISTS trigger_replies (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES trigger_outputs(run_id),
    request_id TEXT NOT NULL,
    body TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT,
    UNIQUE(run_id, request_id)
);
CREATE INDEX IF NOT EXISTS trigger_replies_due ON trigger_replies(state, due_ms);
