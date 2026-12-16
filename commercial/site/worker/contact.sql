CREATE TABLE IF NOT EXISTS contact_receipts (
    request_id TEXT PRIMARY KEY NOT NULL,
    payload_hash TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    name TEXT NOT NULL,
    email TEXT NOT NULL,
    topic TEXT NOT NULL CHECK (topic IN ('general', 'support', 'sales', 'security', 'legal', 'feedback')),
    message TEXT NOT NULL,
    delivery_state TEXT NOT NULL DEFAULT 'queued'
        CHECK (delivery_state IN ('queued', 'sending', 'sent', 'uncertain')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    lease_until INTEGER,
    delivered_at INTEGER,
    CHECK ((delivery_state = 'sending') = (lease_until IS NOT NULL)),
    CHECK ((delivery_state = 'sent') = (delivered_at IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS contact_queue ON contact_receipts (received_at, request_id)
WHERE delivery_state = 'queued';
CREATE INDEX IF NOT EXISTS contact_leases ON contact_receipts (lease_until)
WHERE delivery_state = 'sending';

CREATE TABLE IF NOT EXISTS contact_rate (
    id INTEGER PRIMARY KEY,
    seen_at INTEGER NOT NULL,
    visitor TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS contact_rate_window ON contact_rate (seen_at);
CREATE INDEX IF NOT EXISTS contact_rate_visitor ON contact_rate (visitor, seen_at);

-- After independent confirmation that an uncertain receipt was not sent, a
-- trusted operator can explicitly requeue it (up to three total attempts):
-- UPDATE contact_receipts SET delivery_state = 'queued'
-- WHERE request_id = ? AND delivery_state = 'uncertain' AND attempts < 3;
