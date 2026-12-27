CREATE TABLE IF NOT EXISTS trigger_chat_posts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES trigger_outputs(run_id),
    request_id TEXT NOT NULL,
    connection TEXT NOT NULL,
    service TEXT NOT NULL CHECK (service IN ('slack','discord')),
    channel TEXT NOT NULL,
    context TEXT NOT NULL,
    body TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT,
    UNIQUE(run_id, request_id)
);
CREATE INDEX IF NOT EXISTS trigger_chat_posts_due ON trigger_chat_posts(service, connection, state, due_ms, id);
