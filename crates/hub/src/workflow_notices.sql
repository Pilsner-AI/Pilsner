CREATE TABLE IF NOT EXISTS workflow_notices (
    run_id TEXT NOT NULL REFERENCES workflow_outcomes(run_id),
    kind TEXT NOT NULL CHECK (kind IN ('review_needed','budget_exhausted','evaluator_blocked')),
    delivery_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK (state IN ('ready','sending','sent','failed','uncertain')),
    due_ms BIGINT NOT NULL,
    generation TEXT,
    attempts BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY(run_id,kind)
);
CREATE INDEX IF NOT EXISTS workflow_notice_delivery ON workflow_notices(state,due_ms,run_id,kind);
