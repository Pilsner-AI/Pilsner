-- Leave existing batch handoffs in v1. A single-recipient v2 claim must
-- never fall back to fire-and-forget delivery after a restart.
ALTER TABLE mobile_push_outbox ADD COLUMN requires_receipt INTEGER NOT NULL DEFAULT 0
    CHECK (requires_receipt IN (0, 1) AND (requires_receipt = 0 OR transport = 'socket'));
UPDATE host SET min_reader=54;
PRAGMA user_version=54;
