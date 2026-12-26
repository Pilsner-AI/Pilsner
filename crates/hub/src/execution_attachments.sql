CREATE TABLE execution_attachments (
    id TEXT PRIMARY KEY,
    receipt TEXT NOT NULL REFERENCES receipts(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    provider TEXT NOT NULL CHECK(provider IN ('discord','slack')),
    connection TEXT NOT NULL,
    filename TEXT NOT NULL,
    content_type TEXT,
    byte_size BIGINT CHECK(byte_size BETWEEN 0 AND 8388608),
    locator TEXT NOT NULL,
    UNIQUE(receipt,provider,source_id)
);
