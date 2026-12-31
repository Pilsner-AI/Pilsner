CREATE TABLE mobile_push_outbox (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    next_attempt_ms INTEGER NOT NULL,
    in_flight_until_ms INTEGER,
    last_error TEXT
) STRICT;
CREATE INDEX mobile_push_outbox_due ON mobile_push_outbox(next_attempt_ms, in_flight_until_ms);
UPDATE host SET min_reader=47;
PRAGMA user_version=47;
