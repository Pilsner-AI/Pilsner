CREATE TABLE event_replays (
    original TEXT PRIMARY KEY REFERENCES receipts(id),
    replay TEXT NOT NULL UNIQUE REFERENCES receipts(id)
);
