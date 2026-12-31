CREATE TABLE workflow_outcomes (
    run_id TEXT PRIMARY KEY REFERENCES runs(id),
    local_run_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('research','swarm')),
    expires_ms BIGINT NOT NULL,
    outcome TEXT CHECK (outcome IN ('completed','discarded','failed','canceled')),
    reported_ms BIGINT,
    delivery_id TEXT NOT NULL UNIQUE,
    delivery_state TEXT CHECK (delivery_state IN ('ready','sending','sent','failed','uncertain')),
    due_ms BIGINT,
    generation TEXT,
    attempts BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX workflow_outcome_delivery ON workflow_outcomes(delivery_state,due_ms,run_id);
