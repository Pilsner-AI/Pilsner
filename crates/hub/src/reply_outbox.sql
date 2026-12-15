CREATE TABLE reply_outbox (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    org TEXT NOT NULL REFERENCES organizations(id),
    connection TEXT NOT NULL,
    service TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('waiting','ready','sending','sent','failed','uncertain')),
    attempts BIGINT NOT NULL DEFAULT 0,
    due_ms BIGINT NOT NULL,
    generation TEXT
);
CREATE INDEX reply_due ON reply_outbox(org, connection, service, state, due_ms);
